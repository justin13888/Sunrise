//! The undo history against a real vault, with no seam in between.
//!
//! What the `UniFFI` seam's undo tests assert through Swift-shaped records,
//! asserted here on the shared implementation itself, so a second client
//! inherits the guarantee rather than re-proving it.

use std::sync::Arc;

use sunrise_client_core::history::{UndoHistory, UndoLabels};
use sunrise_client_core::NotUndoable;
use sunrise_core::{
    BulkTaskAction, BulkTaskItem, Clock, Command, Core, CoreConfig, Query, QueryResult, SystemRng,
    Unlock,
};
use sunrise_crypto::keys::VaultRootKey;
use sunrise_domain::planner::PlanIntent;
use sunrise_domain::{
    ContextDraft, ContextPatch, DeferTarget, NoteBody, PlaceDraft, PlacePatch, StreamColor,
    StreamDraft, StreamPatch, SunriseTime, Task, TaskDraft, TaskPatch, TaskState, TriageAction,
};
use sunrise_id::EntityRef;

/// 2026-01-01T00:00:00Z in UTC, so nothing here reads the host clock or zone.
#[derive(Debug)]
struct Fixed;

impl Clock for Fixed {
    fn now_ms(&self) -> u64 {
        1_767_225_600_000
    }
    fn timezone(&self) -> String {
        "UTC".to_owned()
    }
}

async fn open(dir: &std::path::Path) -> Core {
    let cfg = CoreConfig::with_clock(
        dir.to_path_buf(),
        "0.1.0+test",
        Arc::new(Fixed),
        Arc::new(SystemRng),
    );
    Core::open(
        cfg,
        Unlock::DevicePaired {
            root: VaultRootKey::from_bytes([9; 32]),
            paired: None,
        },
    )
    .await
    .expect("open a scratch vault")
}

fn draft(title: &str) -> Command {
    Command::CreateTask(TaskDraft {
        title: title.to_owned(),
        ..TaskDraft::default()
    })
}

async fn task_state(core: &Core, id: EntityRef) -> Option<TaskState> {
    match core.query(Query::EntityById(id)).await {
        Ok(QueryResult::Task(t)) if !t.deleted => Some(t.state),
        _ => None,
    }
}

#[tokio::test]
async fn undo_reopens_a_completion_and_redo_finishes_it_again() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path()).await;
    let history = UndoHistory::new();
    let task = core.submit(draft("Renew passport")).await.unwrap().entity;

    let (_, refused) = history
        .submit(&core, Command::CompleteTask(task), "complete".into())
        .await
        .unwrap();
    assert_eq!(refused, None);
    assert_eq!(task_state(&core, task).await, Some(TaskState::Done));
    assert_eq!(history.labels().undo.as_deref(), Some("complete"));

    assert_eq!(
        history
            .undo(&core)
            .await
            .unwrap()
            .map(|s| s.label)
            .as_deref(),
        Some("complete")
    );
    assert_eq!(task_state(&core, task).await, Some(TaskState::Todo));
    assert_eq!(
        history.labels(),
        UndoLabels {
            undo: None,
            redo: Some("complete".into())
        }
    );

    assert_eq!(
        history
            .redo(&core)
            .await
            .unwrap()
            .map(|s| s.label)
            .as_deref(),
        Some("complete")
    );
    assert_eq!(task_state(&core, task).await, Some(TaskState::Done));
    core.shutdown().await;
}

/// Undo and redo of a create act on one entity throughout, so a second undo
/// deletes it and nothing is left over.
#[tokio::test]
async fn a_redone_create_is_the_same_entity() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path()).await;
    let history = UndoHistory::new();

    let (made, refused) = history
        .submit(&core, draft("Draft"), "create".into())
        .await
        .unwrap();
    assert_eq!(refused, None, "a create is reversible");
    for _ in 0..2 {
        assert!(in_inbox(&core, made.entity).await);
        history.undo(&core).await.unwrap();
        assert_eq!(task_state(&core, made.entity).await, None);
        history.redo(&core).await.unwrap();
    }
    let QueryResult::StreamTasks(inbox) = core.query(Query::Inbox).await.unwrap() else {
        panic!("Inbox answers StreamTasks");
    };
    assert_eq!(inbox.len(), 1);
    core.shutdown().await;
}

/// All the vault holds of a stream or a context.
async fn stream_or_context(core: &Core, id: EntityRef) -> String {
    match core.query(Query::EntityById(id)).await.unwrap() {
        QueryResult::Stream(s) => format!("{s:?}"),
        QueryResult::Context(c) => format!("{c:?}"),
        other => panic!("{other:?}"),
    }
}

/// An edit of a stream or a context is undone field for field in the vault,
/// what no list row carries included, and leaves the field it did not write.
#[tokio::test]
async fn an_edit_of_a_stream_and_of_a_context_is_undone_whole() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path()).await;
    let history = UndoHistory::new();
    let stream = core
        .submit(Command::CreateStream(StreamDraft {
            name: "Travel".into(),
            description: Some(NoteBody(b"before".to_vec())),
            icon: Some("suitcase".into()),
            ..StreamDraft::default()
        }))
        .await
        .unwrap()
        .entity;
    let context = core
        .submit(Command::CreateContext(ContextDraft {
            name: "home".into(),
            description: Some("before".into()),
        }))
        .await
        .unwrap()
        .entity;
    let edits = [
        Command::UpdateStream {
            id: stream,
            patch: StreamPatch {
                description: Some(None),
                color: Some(StreamColor::Rose),
                icon: Some(Some("tent".into())),
                default_context: Some(Some(context)),
                reminder_lead_s: Some(Some(900)),
                ..StreamPatch::default()
            },
        },
        Command::UpdateContext {
            id: context,
            patch: ContextPatch {
                description: Some(Some("after".into())),
                ..ContextPatch::default()
            },
        },
    ];
    for (id, edit) in [stream, context].into_iter().zip(edits) {
        let before = stream_or_context(&core, id).await;
        let (_, refused) = history.submit(&core, edit, "edit".into()).await.unwrap();
        assert_eq!(refused, None);
        let after = stream_or_context(&core, id).await;
        assert_ne!(after, before);
        history.undo(&core).await.unwrap();
        assert_eq!(stream_or_context(&core, id).await, before);
        history.redo(&core).await.unwrap();
        assert_eq!(stream_or_context(&core, id).await, after);
    }
    core.shutdown().await;
}

/// Undo of a delete is a restore (ADR-0065 §3): the task comes back, and
/// redo deletes it again.
#[tokio::test]
async fn undo_of_a_delete_is_a_restore() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path()).await;
    let history = UndoHistory::new();
    let task = core.submit(draft("Gone")).await.unwrap().entity;

    let (_, refused) = history
        .submit(&core, Command::DeleteTask(task), "delete".into())
        .await
        .unwrap();
    assert_eq!(refused, None::<NotUndoable>, "a delete is undoable");
    assert_eq!(task_state(&core, task).await, None);
    assert_eq!(
        history
            .undo(&core)
            .await
            .unwrap()
            .map(|s| s.label)
            .as_deref(),
        Some("delete")
    );
    assert_eq!(
        task_state(&core, task).await,
        Some(TaskState::Todo),
        "restored"
    );
    assert_eq!(
        history
            .redo(&core)
            .await
            .unwrap()
            .map(|s| s.label)
            .as_deref(),
        Some("delete")
    );
    assert_eq!(task_state(&core, task).await, None, "and deleted again");
    core.shutdown().await;
}

/// The live place `id`'s name and label, or `None` once it is gone.
async fn place(core: &Core, id: EntityRef) -> Option<(String, Option<String>)> {
    match core.query(Query::EntityById(id)).await {
        Ok(QueryResult::Places(p)) => p
            .into_iter()
            .find(|p| !p.deleted)
            .map(|p| (p.name, p.address_label)),
        _ => None,
    }
}

/// A place is undoable like every other entity a user makes: the create by
/// a delete, an edit by writing back what it touched (a label it set, by
/// clearing it), and a delete by a restore.
#[tokio::test]
async fn place_commands_are_undone_and_redone() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path()).await;
    let history = UndoHistory::new();

    let (made, refused) = history
        .submit(
            &core,
            Command::CreatePlace(PlaceDraft {
                name: "Office".into(),
                lat_e7: 437_000_000,
                lon_e7: -794_000_000,
                radius_m: 150,
                address_label: None,
            }),
            "create".into(),
        )
        .await
        .unwrap();
    assert_eq!(refused, None, "a place's create is undoable");
    let id = made.entity;
    history.undo(&core).await.unwrap();
    assert_eq!(place(&core, id).await, None, "undo deleted it");
    history.redo(&core).await.unwrap();
    assert_eq!(
        place(&core, id).await,
        Some(("Office".into(), None)),
        "redo brought it back"
    );

    let (_, refused) = history
        .submit(
            &core,
            Command::UpdatePlace {
                id,
                patch: PlacePatch {
                    name: Some("Home".into()),
                    address_label: Some(Some("1 Main St".into())),
                    ..PlacePatch::default()
                },
            },
            "rename".into(),
        )
        .await
        .unwrap();
    assert_eq!(refused, None, "a place's edit is undoable");
    assert_eq!(
        place(&core, id).await,
        Some(("Home".into(), Some("1 Main St".into())))
    );
    history.undo(&core).await.unwrap();
    assert_eq!(
        place(&core, id).await,
        Some(("Office".into(), None)),
        "the old name back, and the label it never had cleared"
    );
    history.redo(&core).await.unwrap();
    assert_eq!(
        place(&core, id).await,
        Some(("Home".into(), Some("1 Main St".into())))
    );

    let (_, refused) = history
        .submit(&core, Command::DeletePlace(id), "delete".into())
        .await
        .unwrap();
    assert_eq!(refused, None, "a place's delete is undoable");
    assert_eq!(place(&core, id).await, None);
    history.undo(&core).await.unwrap();
    assert_eq!(
        place(&core, id).await,
        Some(("Home".into(), Some("1 Main St".into()))),
        "restored as it was"
    );
    core.shutdown().await;
}

async fn in_inbox(core: &Core, id: EntityRef) -> bool {
    let QueryResult::StreamTasks(inbox) = core.query(Query::Inbox).await.unwrap() else {
        panic!("Inbox answers StreamTasks");
    };
    inbox.iter().any(|t| t.id == id)
}

/// A triage takes a task out of the Inbox and its undo puts it back; redo
/// takes it out again. The rows the inverse is read from have to be read for
/// it, or the step is refused and nothing goes on the stack.
#[tokio::test]
async fn a_triage_is_undone_and_redone() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path()).await;
    let history = UndoHistory::new();
    let task = core.submit(draft("Call mum")).await.unwrap().entity;
    assert!(in_inbox(&core, task).await);

    let (_, refused) = history
        .submit(
            &core,
            Command::MarkTriaged { ids: vec![task] },
            "triage".into(),
        )
        .await
        .unwrap();
    assert_eq!(refused, None, "a triage is undoable");
    assert!(!in_inbox(&core, task).await);

    assert_eq!(
        history
            .undo(&core)
            .await
            .unwrap()
            .map(|s| s.label)
            .as_deref(),
        Some("triage")
    );
    assert!(in_inbox(&core, task).await, "undo returned it to the Inbox");
    assert_eq!(
        history
            .redo(&core)
            .await
            .unwrap()
            .map(|s| s.label)
            .as_deref(),
        Some("triage")
    );
    assert!(!in_inbox(&core, task).await, "redo triaged it again");
    core.shutdown().await;
}

/// The other direction: returning a task to the Inbox is undone by triaging
/// it again.
#[tokio::test]
async fn a_return_to_the_inbox_is_undone_and_redone() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path()).await;
    let history = UndoHistory::new();
    let task = core.submit(draft("Call mum")).await.unwrap().entity;
    core.submit(Command::MarkTriaged { ids: vec![task] })
        .await
        .unwrap();

    let (_, refused) = history
        .submit(
            &core,
            Command::ReturnToInbox { ids: vec![task] },
            "untriage".into(),
        )
        .await
        .unwrap();
    assert_eq!(refused, None, "an untriage is undoable");
    assert!(in_inbox(&core, task).await);

    history.undo(&core).await.unwrap();
    assert!(!in_inbox(&core, task).await, "undo triaged it again");
    history.redo(&core).await.unwrap();
    assert!(in_inbox(&core, task).await, "redo returned it again");
    core.shutdown().await;
}

/// A triage step survives the written history a client whose session spans
/// processes keeps: written, read back into a fresh history, and undone there.
#[tokio::test]
async fn a_triage_step_is_undone_from_a_written_history() {
    use sunrise_client_core::history::persist;

    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path()).await;
    let history = UndoHistory::new();
    let task = core.submit(draft("Call mum")).await.unwrap().entity;
    history
        .submit(
            &core,
            Command::MarkTriaged { ids: vec![task] },
            "triage".into(),
        )
        .await
        .unwrap();

    let (json, dropped) = persist::to_json(&history.snapshot()).unwrap();
    assert_eq!(dropped, 0, "the step is written, not left out");
    let later = UndoHistory::from_stacks(persist::from_json(&json).unwrap());
    assert_eq!(later.labels().undo.as_deref(), Some("triage"));
    later.undo(&core).await.unwrap();
    assert!(in_inbox(&core, task).await);
    core.shutdown().await;
}

/// A triage that changes nothing (the task is already triaged) has nothing
/// to undo, and says so rather than recording a step that does nothing.
#[tokio::test]
async fn a_triage_that_changes_nothing_is_refused_for_undo() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path()).await;
    let history = UndoHistory::new();
    let task = core.submit(draft("Call mum")).await.unwrap().entity;
    core.submit(Command::MarkTriaged { ids: vec![task] })
        .await
        .unwrap();

    let (_, refused) = history
        .submit(
            &core,
            Command::MarkTriaged { ids: vec![task] },
            "triage".into(),
        )
        .await
        .unwrap();
    assert_eq!(refused, Some(NotUndoable::Unsupported));
    assert_eq!(history.labels(), UndoLabels::default());
    core.shutdown().await;
}

async fn whole_task(core: &Core, id: EntityRef) -> Task {
    match core.query(Query::EntityById(id)).await {
        Ok(QueryResult::Task(t)) => *t,
        other => panic!("{other:?}"),
    }
}

/// What a row's action sends: one bulk command, over one row or several.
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

/// A reopen is one step like any other: its undo gives back the ending the
/// task had, a backdated completion's day and a drop's reason included, and
/// its redo reopens it again.
#[tokio::test]
async fn undo_of_a_reopen_restores_the_ending_the_task_had() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path()).await;
    let endings = [
        TriageAction::AlreadyDone {
            completed_at: SunriseTime::all_day(jiff::civil::date(2026, 1, 1)),
        },
        TriageAction::Drop {
            reason: Some("no longer needed".into()),
        },
    ];
    for action in endings {
        let history = UndoHistory::new();
        let task = core.submit(draft("Renew passport")).await.unwrap().entity;
        let triage = Command::Triage {
            ids: vec![task],
            action,
        };
        core.submit(triage).await.unwrap();
        let before = whole_task(&core, task).await;

        history
            .submit(
                &core,
                bulk(&[task], &to_state(TaskState::Todo)),
                "reopen".into(),
            )
            .await
            .unwrap();
        let open = whole_task(&core, task).await;
        assert_eq!(
            (open.state, open.completed_at, open.cancel_reason),
            (TaskState::Todo, None, None)
        );

        let undone = history.undo(&core).await.unwrap();
        assert_eq!(undone.unwrap().label, "reopen");
        let after = whole_task(&core, task).await;
        assert_eq!(after.state, before.state);
        assert_eq!(after.completed_at, before.completed_at);
        assert_eq!(after.cancel_reason, before.cancel_reason);

        history.redo(&core).await.unwrap();
        assert_eq!(task_state(&core, task).await, Some(TaskState::Todo));
    }
    core.shutdown().await;
}

/// An action that changes nothing succeeds, records no step, and leaves the
/// step before it, and what could be redone, as they were. An action that is
/// refused is still an error.
#[tokio::test]
async fn an_action_that_changes_nothing_succeeds_and_records_no_step() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path()).await;
    let history = UndoHistory::new();
    let one = core.submit(draft("One")).await.unwrap().entity;
    let two = core.submit(draft("Two")).await.unwrap().entity;
    let rename = |title: &str| Command::UpdateTask {
        id: one,
        patch: TaskPatch {
            title: Some(title.into()),
            ..TaskPatch::default()
        },
    };
    for title in ["First", "Second"] {
        history
            .submit(&core, rename(title), title.into())
            .await
            .unwrap();
    }
    history.undo(&core).await.unwrap();
    let labels = history.labels();
    assert_eq!(
        labels,
        UndoLabels {
            undo: Some("First".into()),
            redo: Some("Second".into())
        }
    );

    for ids in [&[one][..], &[one, two]] {
        let (res, refused) = history
            .submit(
                &core,
                bulk(ids, &to_state(TaskState::Todo)),
                "reopen".into(),
            )
            .await
            .unwrap();
        assert!(res.logged_nothing());
        assert_eq!((res.entity, refused), (one, None));
        assert_eq!(history.labels(), labels);
    }

    let missing = EntityRef::new(sunrise_id::EntityKind::Task, [7; 16]);
    let refused = history
        .submit(
            &core,
            bulk(&[one, missing], &to_state(TaskState::Todo)),
            "reopen".into(),
        )
        .await;
    assert!(refused.is_err());
    core.shutdown().await;
}

/// A bulk command whose first row did not change still wrote the others, and
/// is a step to undo.
#[tokio::test]
async fn a_selection_changed_in_part_is_a_step() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path()).await;
    let history = UndoHistory::new();
    let open_already = core.submit(draft("Open")).await.unwrap().entity;
    let done = core.submit(draft("Done")).await.unwrap().entity;
    core.submit(Command::CompleteTask(done)).await.unwrap();

    let (res, _) = history
        .submit(
            &core,
            bulk(&[open_already, done], &to_state(TaskState::Todo)),
            "reopen".into(),
        )
        .await
        .unwrap();
    assert!(!res.logged_nothing());
    assert_eq!(res.entity, open_already, "the first task is still reported");
    assert_eq!(history.labels().undo.as_deref(), Some("reopen"));
    history.undo(&core).await.unwrap();
    assert_eq!(task_state(&core, done).await, Some(TaskState::Done));
    assert_eq!(task_state(&core, open_already).await, Some(TaskState::Todo));
    core.shutdown().await;
}

/// Undoing what another device already reversed changes nothing and is no
/// error. It spends its own step and no other: the older one stays.
#[tokio::test]
async fn an_undo_with_nothing_left_to_reverse_leaves_the_older_step() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path()).await;
    let history = UndoHistory::new();
    let one = core.submit(draft("One")).await.unwrap().entity;
    let two = core.submit(draft("Two")).await.unwrap().entity;
    for (id, label) in [(one, "older"), (two, "newer")] {
        history
            .submit(&core, bulk(&[id], &BulkTaskAction::Complete), label.into())
            .await
            .unwrap();
    }
    // Past the history, as a synced write is.
    core.submit(bulk(&[two], &to_state(TaskState::Todo)))
        .await
        .unwrap();

    assert_eq!(
        history
            .undo(&core)
            .await
            .unwrap()
            .map(|s| s.label)
            .as_deref(),
        Some("newer")
    );
    assert_eq!(task_state(&core, one).await, Some(TaskState::Done));
    assert_eq!(history.labels().undo.as_deref(), Some("older"));
    core.shutdown().await;
}

async fn plan_of(core: &Core, id: EntityRef) -> Option<SunriseTime> {
    match core.query(Query::EntityById(id)).await {
        Ok(QueryResult::Task(t)) => t.planned_at,
        other => panic!("{other:?}"),
    }
}

/// A previewed plan committed through the history is one step: an undo puts
/// back every plan it changed, and a redo writes the same times again.
#[tokio::test]
async fn a_committed_plan_is_one_step_undone_and_redone() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path()).await;
    let history = UndoHistory::new();
    let one = core.submit(draft("One")).await.unwrap().entity;
    let two = core.submit(draft("Two")).await.unwrap().entity;
    let day = jiff::civil::date(2026, 1, 1);
    let intent = PlanIntent::AutoPlace {
        tasks: vec![one, two],
        day,
        not_before: None,
        pinned: Vec::new(),
    };
    let diff = core.plan_preview(&intent).unwrap();
    let (done, refused) = history
        .commit_plan(&core, &diff, "plan the day".into())
        .await
        .unwrap();
    assert_eq!((done.moved, refused), (2, None));
    let placed = [plan_of(&core, one).await, plan_of(&core, two).await];
    assert!(placed.iter().all(Option::is_some) && placed[0] != placed[1]);
    assert_eq!(history.labels().undo.as_deref(), Some("plan the day"));

    history.undo(&core).await.unwrap();
    assert_eq!(plan_of(&core, one).await, None);
    assert_eq!(plan_of(&core, two).await, None);
    history.redo(&core).await.unwrap();
    assert_eq!(
        [plan_of(&core, one).await, plan_of(&core, two).await],
        placed
    );

    // A diff no longer remembered writes nothing and leaves no step.
    assert!(history
        .commit_plan(&core, &diff, "again".into())
        .await
        .is_err());
    assert_eq!(history.labels().undo.as_deref(), Some("plan the day"));
    core.shutdown().await;
}

/// The redo of a "next free slot" writes the slot it found, not whichever is
/// free by then.
#[tokio::test]
async fn redoing_a_next_free_slot_puts_the_same_slot_back() {
    let dir = tempfile::tempdir().unwrap();
    let core = open(dir.path()).await;
    let history = UndoHistory::new();
    let id = core.submit(draft("One")).await.unwrap().entity;
    let defer = Command::Triage {
        ids: vec![id],
        action: TriageAction::Defer {
            to: DeferTarget::NextFreeSlot,
        },
    };
    history.submit(&core, defer, "defer".into()).await.unwrap();
    let slot = plan_of(&core, id).await;
    assert!(slot.is_some());
    history.undo(&core).await.unwrap();
    assert_eq!(plan_of(&core, id).await, None);

    let taken = core.submit(draft("In its place")).await.unwrap().entity;
    let patch = TaskPatch {
        planned_at: Some(slot.clone()),
        ..TaskPatch::default()
    };
    let take = Command::UpdateTask { id: taken, patch };
    core.submit(take).await.unwrap();
    history.redo(&core).await.unwrap();
    assert_eq!(plan_of(&core, id).await, slot);
    core.shutdown().await;
}
