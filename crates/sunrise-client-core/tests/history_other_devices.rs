//! Undo and redo over a vault another device has written to since.
//!
//! Each test writes past the history between an action and its undo, or
//! between the undo and its redo, as a synced write does, and says what the
//! replay takes back and what it leaves to the other device.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use sunrise_client_core::history::{UndoHistory, UndoLabels};
use sunrise_core::{
    BulkTaskAction, BulkTaskItem, Clock, Command, Core, CoreConfig, Query, QueryResult, SystemRng,
    Unlock,
};
use sunrise_crypto::keys::VaultRootKey;
use sunrise_domain::{
    BlockDraft, ContextDraft, PlaceDraft, PlacePatch, RRule, RoutineCatchupPolicy, RoutineDraft,
    SavedViewDraft, ShiftDraft, StreamDraft, SunriseTime, Task, TaskDraft, TaskPatch, TaskState,
    TaskTemplate, TriageAction, ViewFilter, ViewKind, ViewSort,
};
use sunrise_id::{EntityKind, EntityRef};

/// 2026-01-01T00:00:00Z in UTC and a second later on each read, so no two
/// writes share a time and nothing here reads the host clock or zone.
#[derive(Debug)]
struct Ticking(AtomicU64);

impl Clock for Ticking {
    fn now_ms(&self) -> u64 {
        self.0.fetch_add(1_000, Ordering::Relaxed)
    }
    fn timezone(&self) -> String {
        "UTC".to_owned()
    }
}

/// One action, over whichever tasks it is given.
type OverTasks = dyn Fn(&[EntityRef]) -> Command;

/// The delete of an entity of one kind.
type DeleteOf = fn(EntityRef) -> Command;

/// A vault, its history, and the tasks a test acts on.
struct Vault {
    core: Core,
    history: UndoHistory,
    _dir: tempfile::TempDir,
}

impl Vault {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let cfg = CoreConfig::with_clock(
            dir.path().to_path_buf(),
            "0.1.0+test",
            Arc::new(Ticking(AtomicU64::new(1_767_225_600_000))),
            Arc::new(SystemRng),
        );
        let unlock = Unlock::DevicePaired {
            root: VaultRootKey::from_bytes([9; 32]),
            paired: None,
        };
        Self {
            core: Core::open(cfg, unlock).await.expect("open a vault"),
            history: UndoHistory::new(),
            _dir: dir,
        }
    }

    /// Past the history, as another device's write is.
    async fn elsewhere(&self, cmd: Command) -> EntityRef {
        self.core.submit(cmd).await.unwrap().entity
    }

    /// Through the history, under `label`.
    async fn act(&self, cmd: Command, label: &str) -> EntityRef {
        let (res, refused) = self
            .history
            .submit(&self.core, cmd, label.into())
            .await
            .unwrap();
        assert_eq!(refused, None, "{label} is undoable");
        res.entity
    }

    async fn task(&self, title: &str) -> EntityRef {
        self.elsewhere(Command::CreateTask(TaskDraft {
            title: title.into(),
            ..TaskDraft::default()
        }))
        .await
    }

    async fn read(&self, id: EntityRef) -> Task {
        match self.core.query(Query::EntityById(id)).await {
            Ok(QueryResult::Task(t)) => *t,
            other => panic!("{other:?}"),
        }
    }

    async fn state(&self, id: EntityRef) -> TaskState {
        self.read(id).await.state
    }

    /// Undo, which must succeed on the step called `label`.
    async fn undo(&self, label: &str) {
        let undone = self.history.undo(&self.core).await.unwrap();
        assert_eq!(undone.as_deref(), Some(label));
    }

    /// Redo, which must succeed on the step called `label`.
    async fn redo(&self, label: &str) {
        let redone = self.history.redo(&self.core).await.unwrap();
        assert_eq!(redone.as_deref(), Some(label));
    }

    fn assert_offers(&self, undo: Option<&str>, redo: Option<&str>) {
        let expected = UndoLabels {
            undo: undo.map(Into::into),
            redo: redo.map(Into::into),
        };
        assert_eq!(self.history.labels(), expected);
        assert_eq!(self.history.undo_steps(), usize::from(undo.is_some()));
        assert_eq!(self.history.redo_steps(), usize::from(redo.is_some()));
    }
}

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

fn set_state(id: EntityRef, state: TaskState) -> Command {
    Command::UpdateTask {
        id,
        patch: TaskPatch {
            state: Some(state),
            ..TaskPatch::default()
        },
    }
}

fn done_on_new_year() -> TriageAction {
    TriageAction::AlreadyDone {
        completed_at: SunriseTime::all_day(jiff::civil::date(2026, 1, 1)),
    }
}

fn dropped() -> TriageAction {
    TriageAction::Drop {
        reason: Some("no longer needed".into()),
    }
}

/// The two endings, each with the one another device gives the task instead.
fn opposite_endings() -> [(TriageAction, TriageAction); 2] {
    [
        (dropped(), done_on_new_year()),
        (done_on_new_year(), dropped()),
    ]
}

fn triage(ids: &[EntityRef], action: TriageAction) -> Command {
    Command::Triage {
        ids: ids.to_vec(),
        action,
    }
}

/// Reopen a task, end it the other way on another device, undo: the other
/// device's ending stands, the undo is no error, and nothing is left to redo.
#[tokio::test]
async fn undoing_a_reopen_leaves_the_opposite_ending_of_another_device() {
    for (first, theirs) in opposite_endings() {
        let v = Vault::new().await;
        let task = v.task("Renew passport").await;
        v.elsewhere(triage(&[task], first)).await;
        v.act(set_state(task, TaskState::Todo), "reopen").await;
        v.elsewhere(triage(&[task], theirs)).await;
        let before = v.read(task).await;

        v.undo("reopen").await;
        assert_eq!(v.read(task).await, before);
        v.assert_offers(None, None);
    }
}

/// The same over a selection: the superseded row is left alone, the other is
/// undone, and the redo reopens only that one.
#[tokio::test]
async fn undoing_a_reopen_of_a_selection_still_undoes_the_other_rows() {
    for (first, theirs) in opposite_endings() {
        let v = Vault::new().await;
        let (moved_on, ours) = (v.task("A").await, v.task("B").await);
        v.elsewhere(triage(&[moved_on, ours], first)).await;
        let ended = v.read(ours).await;
        v.act(
            bulk(&[moved_on, ours], &to_state(TaskState::Todo)),
            "reopen",
        )
        .await;
        v.elsewhere(triage(&[moved_on], theirs)).await;
        let before = v.read(moved_on).await;

        v.undo("reopen").await;
        assert_eq!(v.read(moved_on).await, before);
        let restored = v.read(ours).await;
        assert_eq!(restored.state, ended.state);
        assert_eq!(restored.completed_at, ended.completed_at);
        assert_eq!(restored.cancel_reason, ended.cancel_reason);

        v.redo("reopen").await;
        assert_eq!(v.read(moved_on).await, before, "not reopened by the redo");
        assert_eq!(v.state(ours).await, TaskState::Todo);
    }
}

/// Only the ending is superseded: the fields the step also wrote go back, and
/// forward again, without it.
#[tokio::test]
async fn a_superseded_ending_does_not_hold_back_the_other_fields() {
    let v = Vault::new().await;
    let task = v.task("Old").await;
    v.elsewhere(Command::CompleteTask(task)).await;
    let patch = TaskPatch {
        title: Some("New".into()),
        state: Some(TaskState::Todo),
        ..TaskPatch::default()
    };
    v.act(Command::UpdateTask { id: task, patch }, "edit").await;
    v.elsewhere(triage(&[task], dropped())).await;

    for (title, redo) in [("Old", false), ("New", true), ("Old", false)] {
        if redo {
            v.redo("edit").await;
        } else {
            v.undo("edit").await;
        }
        let now = v.read(task).await;
        assert_eq!(now.title, title);
        assert_eq!(now.state, TaskState::Cancelled);
        assert_eq!(now.cancel_reason.as_deref(), Some("no longer needed"));
    }
}

/// A redo is held to the same: a task ended the other way since the undo
/// keeps that ending, however the step ends its tasks, and the next undo does
/// not reopen it.
#[tokio::test]
async fn a_redo_leaves_the_opposite_ending_of_another_device() {
    let complete = |ids: &[EntityRef]| bulk(ids, &BulkTaskAction::Complete);
    let cancel = |ids: &[EntityRef]| bulk(ids, &to_state(TaskState::Cancelled));
    let backdate = |ids: &[EntityRef]| triage(ids, done_on_new_year());
    let give_up = |ids: &[EntityRef]| triage(ids, dropped());
    let cases: [(&OverTasks, TaskState, TriageAction); 4] = [
        (&complete, TaskState::Done, dropped()),
        (&backdate, TaskState::Done, dropped()),
        (&cancel, TaskState::Cancelled, done_on_new_year()),
        (&give_up, TaskState::Cancelled, done_on_new_year()),
    ];
    for (action, ending, theirs) in cases {
        let v = Vault::new().await;
        let (moved_on, ours) = (v.task("A").await, v.task("B").await);
        v.act(action(&[moved_on, ours]), "end").await;
        v.undo("end").await;
        v.elsewhere(triage(&[moved_on], theirs)).await;
        let before = v.read(moved_on).await;

        v.redo("end").await;
        assert_eq!(v.read(moved_on).await, before);
        assert_eq!(v.state(ours).await, ending);
        v.undo("end").await;
        assert_eq!(v.read(moved_on).await, before);
        assert_eq!(v.state(ours).await, TaskState::Todo);
    }

    // One task, by the single command: nothing is left of the step.
    let v = Vault::new().await;
    let task = v.task("A").await;
    v.act(Command::CompleteTask(task), "complete").await;
    v.undo("complete").await;
    v.elsewhere(triage(&[task], dropped())).await;
    v.redo("complete").await;
    assert_eq!(v.state(task).await, TaskState::Cancelled);
    v.assert_offers(None, None);
}

/// A task another device has already completed is not this redo's, so the
/// undo after it does not reopen it.
#[tokio::test]
async fn a_redo_of_what_another_device_did_is_not_undone() {
    let v = Vault::new().await;
    let task = v.task("A").await;
    v.act(Command::CompleteTask(task), "complete").await;
    v.undo("complete").await;
    v.elsewhere(Command::CompleteTask(task)).await;
    let before = v.read(task).await;

    v.redo("complete").await;
    assert_eq!(v.read(task).await, before, "with its own completion time");
    v.assert_offers(None, None);
}

/// Undoing a delete of a selection restores the rows still deleted, and its
/// redo deletes only those again.
#[tokio::test]
async fn undoing_a_delete_skips_what_another_device_restored() {
    let v = Vault::new().await;
    let (theirs, ours) = (v.task("A").await, v.task("B").await);
    v.act(bulk(&[theirs, ours], &BulkTaskAction::Delete), "delete")
        .await;
    v.elsewhere(Command::Restore(theirs)).await;

    v.undo("delete").await;
    assert!(!v.read(theirs).await.deleted);
    assert!(!v.read(ours).await.deleted);
    v.redo("delete").await;
    assert!(
        !v.read(theirs).await.deleted,
        "the other device restored it"
    );
    assert!(v.read(ours).await.deleted);

    // With every row restored there, no empty command is sent.
    v.elsewhere(Command::Restore(ours)).await;
    v.undo("delete").await;
    v.assert_offers(None, None);
}

/// One of each kind a delete is undone for, and its delete.
fn deletable() -> Vec<(Command, DeleteOf)> {
    let at = |h| SunriseTime::floating(jiff::civil::date(2026, 1, 2).at(h, 0, 0, 0));
    let whole_stream = |id| Command::DeleteStream {
        id,
        disposition: sunrise_domain::Disposition::Detach,
    };
    let whole_block = |id| Command::DeleteBlock {
        id,
        scope: sunrise_domain::EditScope::All,
    };
    vec![
        (
            Command::CreateTask(TaskDraft {
                title: "Task".into(),
                ..TaskDraft::default()
            }),
            Command::DeleteTask,
        ),
        (
            Command::CreateStream(StreamDraft {
                name: "Stream".into(),
                ..StreamDraft::default()
            }),
            whole_stream,
        ),
        (
            Command::CreateContext(ContextDraft {
                name: "context".into(),
                ..ContextDraft::default()
            }),
            Command::DeleteContext,
        ),
        (
            Command::CreateRoutine(RoutineDraft {
                template: TaskTemplate {
                    title: "Water plants".into(),
                    stream_id: None,
                    contexts: Vec::new(),
                    energy: None,
                    priority: None,
                    estimated_duration_s: None,
                    body: None,
                    unknown: sunrise_domain::Unknowns::new(),
                },
                rrule: RRule::parse("FREQ=WEEKLY").unwrap(),
                timezone: "UTC".into(),
                starts_at: at(9),
                ends_at: None,
                scheduling_constraints: Vec::new(),
                catchup_policy: RoutineCatchupPolicy::Skip,
            }),
            Command::DeleteRoutine,
        ),
        (
            Command::CreateBlock(BlockDraft {
                stream_id: None,
                starts_at: at(9),
                ends_at: at(10),
                title: Some("Block".into()),
                title_track_task: false,
                tasks: Vec::new(),
            }),
            whole_block,
        ),
        (
            Command::CreateSavedView(SavedViewDraft {
                name: "View".into(),
                view: ViewKind::Today,
                filter: ViewFilter::default(),
                sort: ViewSort::Default,
            }),
            Command::DeleteSavedView,
        ),
        (Command::CreatePlace(office()), Command::DeletePlace),
        (
            Command::CreateShift(ShiftDraft {
                name: "Shift".into(),
                starts_at: None,
                ends_at: None,
                zone: None,
                place: None,
                primary_streams: std::collections::BTreeSet::default(),
                primary_contexts: std::collections::BTreeSet::default(),
            }),
            Command::DeleteShift,
        ),
    ]
}

fn office() -> PlaceDraft {
    PlaceDraft {
        name: "Office".into(),
        lat_e7: 437_000_000,
        lon_e7: -794_000_000,
        radius_m: 150,
        address_label: None,
    }
}

/// Every kind takes the same path: a delete another device has undone is
/// spent quietly, and so is the undo of a create another device has deleted.
/// The core's own `Restore` still refuses what is not deleted.
#[tokio::test]
async fn what_is_already_restored_or_deleted_is_left_alone_for_every_kind() {
    let v = Vault::new().await;
    for (create, delete) in deletable() {
        let id = v.elsewhere(create.clone()).await;
        v.act(delete(id), "delete").await;
        v.elsewhere(Command::Restore(id)).await;
        v.undo("delete").await;
        v.assert_offers(None, None);
        let again = v.core.submit(Command::Restore(id)).await;
        assert!(again.is_err(), "{id} is live, and the core says so");
        v.elsewhere(delete(id)).await;

        let id = v.act(create, "create").await;
        v.elsewhere(delete(id)).await;
        v.undo("create").await;
        v.assert_offers(None, None);
        v.elsewhere(Command::Restore(id)).await;
        v.elsewhere(delete(id)).await;
    }
}

/// A row the action did not change is in neither its undo nor its redo,
/// whatever another device has made of it since.
#[tokio::test]
async fn a_task_already_done_is_left_out_of_the_undo_of_a_completion() {
    let v = Vault::new().await;
    let (done, open) = (v.task("Done").await, v.task("Open").await);
    v.elsewhere(Command::CompleteTask(done)).await;
    let stamped = v.read(done).await;
    v.act(bulk(&[done, open], &BulkTaskAction::Complete), "complete")
        .await;
    assert_eq!(
        v.read(done).await,
        stamped,
        "completing it again is no write"
    );
    v.elsewhere(set_state(done, TaskState::Todo)).await;

    v.undo("complete").await;
    assert_eq!(v.state(done).await, TaskState::Todo, "still reopened");
    assert_eq!(v.state(open).await, TaskState::Todo);
    v.redo("complete").await;
    assert_eq!(v.state(done).await, TaskState::Todo, "still reopened");
    assert_eq!(v.state(open).await, TaskState::Done);
}

/// The undo of a delete restores what it deleted, and not a task that was
/// deleted before it.
#[tokio::test]
async fn a_task_already_deleted_is_left_out_of_the_undo_of_a_delete() {
    let v = Vault::new().await;
    let (gone, live) = (v.task("Gone").await, v.task("Live").await);
    v.elsewhere(Command::DeleteTask(gone)).await;
    v.act(bulk(&[gone, live], &BulkTaskAction::Delete), "delete")
        .await;

    v.undo("delete").await;
    assert!(v.read(gone).await.deleted);
    assert!(!v.read(live).await.deleted);
    v.elsewhere(Command::Restore(gone)).await;
    v.redo("delete").await;
    assert!(!v.read(gone).await.deleted, "restored elsewhere since");
    assert!(v.read(live).await.deleted);
}

/// The triage commands and a move keep to the rows they changed too. The redo
/// of a move puts back the keys the move wrote.
#[tokio::test]
async fn triage_and_moves_leave_out_the_rows_they_did_not_change() {
    let v = Vault::new().await;
    let ids = [v.task("A").await, v.task("B").await];
    let (same, changed) = (ids[0], ids[1]);

    let cancelled = TriageAction::Drop { reason: None };
    v.elsewhere(set_state(same, TaskState::Cancelled)).await;
    v.act(triage(&ids, cancelled), "drop").await;
    v.elsewhere(set_state(same, TaskState::Todo)).await;
    v.undo("drop").await;
    assert_eq!(v.state(same).await, TaskState::Todo);
    v.redo("drop").await;
    assert_eq!(v.state(same).await, TaskState::Todo);
    assert_eq!(v.state(changed).await, TaskState::Cancelled);

    v.elsewhere(Command::MarkTriaged { ids: vec![same] }).await;
    v.act(Command::MarkTriaged { ids: ids.to_vec() }, "triage")
        .await;
    v.elsewhere(Command::ReturnToInbox { ids: vec![same] })
        .await;
    v.undo("triage").await;
    v.redo("triage").await;
    assert_eq!(v.read(same).await.triaged_at, None);
    assert!(v.read(changed).await.triaged_at.is_some());

    let place = |ids: Vec<EntityRef>| Command::MoveTasks {
        ids,
        after: None,
        before: None,
    };
    let third = v.task("C").await;
    v.elsewhere(place(vec![same, third])).await;
    v.act(place(ids.to_vec()), "reorder").await;
    let key = v.read(changed).await.sort_order;
    assert!(key.is_some());
    let their_key = TaskPatch {
        sort_order: Some(None),
        ..TaskPatch::default()
    };
    v.elsewhere(Command::UpdateTask {
        id: same,
        patch: their_key,
    })
    .await;
    v.undo("reorder").await;
    assert_eq!(v.read(changed).await.sort_order, None);
    assert_eq!(v.read(same).await.sort_order, None);
    v.redo("reorder").await;
    assert_eq!(v.read(changed).await.sort_order, key);
    assert_eq!(v.read(same).await.sort_order, None, "moved elsewhere since");
}

/// A replay refused for any other reason is an error that keeps its step,
/// both ways, so it works once the reason is gone.
#[tokio::test]
async fn a_refused_replay_keeps_its_step() {
    let v = Vault::new().await;
    let id = v.elsewhere(Command::CreatePlace(office())).await;
    let patch = PlacePatch {
        name: Some("Home".into()),
        ..PlacePatch::default()
    };
    v.act(Command::UpdatePlace { id, patch }, "rename").await;
    let name = || async {
        match v.core.query(Query::EntityById(id)).await {
            Ok(QueryResult::Places(p)) => p[0].name.clone(),
            other => panic!("{other:?}"),
        }
    };

    v.elsewhere(Command::DeletePlace(id)).await;
    assert!(v.history.undo(&v.core).await.is_err());
    v.assert_offers(Some("rename"), None);
    v.elsewhere(Command::Restore(id)).await;
    v.undo("rename").await;
    assert_eq!(name().await, "Office");

    v.elsewhere(Command::DeletePlace(id)).await;
    assert!(v.history.redo(&v.core).await.is_err());
    v.assert_offers(None, Some("rename"));
    v.elsewhere(Command::Restore(id)).await;
    v.redo("rename").await;
    assert_eq!(name().await, "Home");
}

/// A step of several commands refused part-way is split: what was applied can
/// be redone, and the rest is still there to undo.
#[tokio::test]
async fn a_step_refused_part_way_keeps_both_halves() {
    use sunrise_client_core::history::UndoStacks;
    use sunrise_client_core::undo::UndoEntry;

    let v = Vault::new().await;
    let task = v.task("A").await;
    v.elsewhere(Command::CompleteTask(task)).await;
    let missing = EntityRef::new(EntityKind::Place, [7; 16]);
    let mut stacks = UndoStacks::default();
    stacks.push(UndoEntry {
        label: "both".into(),
        forward: vec![Command::DeletePlace(missing), Command::CompleteTask(task)],
        backward: vec![set_state(task, TaskState::Todo), Command::Restore(missing)],
    });
    let history = UndoHistory::from_stacks(stacks);

    assert!(history.undo(&v.core).await.is_err());
    assert_eq!(v.state(task).await, TaskState::Todo);
    assert_eq!((history.undo_steps(), history.redo_steps()), (1, 1));
    history.redo(&v.core).await.unwrap();
    assert_eq!(v.state(task).await, TaskState::Done);
}
