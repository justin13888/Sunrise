//! What a recorded step still means, once other devices have written since.
//!
//! A step names rows as they were when it was made, and by the time it is
//! replayed another device may have moved them on. Three kinds of row leave a
//! step, from the side being replayed and from the side that would reverse
//! the replay, so neither an undo nor the redo after it takes back something
//! this device did not do:
//!
//! * a task whose present state cannot move to the one being put back
//!   ([`TaskState::can_transition_to`]): it keeps its state, completion time
//!   and drop reason, and its other fields are still replayed;
//! * an entity to restore that is not deleted, or to delete that already is;
//! * a row the write left as it was, which the engine reports
//!   ([`CommandResult::unchanged`], [`CommandResult::logged_nothing`]).
//!
//! The engine's rules get no exception here, and no error text is read: what
//! leaves is decided from the entity as the vault holds it.
//!
//! [`CommandResult::unchanged`]: sunrise_core::CommandResult::unchanged
//! [`CommandResult::logged_nothing`]: sunrise_core::CommandResult::logged_nothing

use std::collections::BTreeSet;

use sunrise_core::{BulkTaskAction, BulkTaskItem, Command, Core, CoreError, Query, QueryResult};
use sunrise_domain::{TaskPatch, TaskState, TriageAction};
use sunrise_id::EntityRef;

/// How much of a task leaves a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    /// All of it.
    Row,
    /// Its state, completion time and drop reason.
    Ending,
}

/// One command of a step about to be replayed, and the command that reverses
/// it.
#[derive(Debug, Clone)]
pub(super) struct Pair {
    pub(super) replayed: Command,
    pub(super) reverse: Command,
}

impl Pair {
    /// The pair without `part` of the tasks `ids`, or `None` when that leaves
    /// nothing to replay or nothing to reverse.
    pub(super) fn without(self, ids: &BTreeSet<EntityRef>, part: Part) -> Option<Self> {
        Some(Self {
            replayed: without(self.replayed, ids, part)?,
            reverse: without(self.reverse, ids, part)?,
        })
    }

    /// The pair as it can be replayed on `core` now, or `None` when another
    /// device has left it nothing to do.
    pub(super) async fn reconciled(self, core: &Core) -> Result<Option<Self>, CoreError> {
        let mut superseded = BTreeSet::new();
        for (id, next) in endings(&self.replayed) {
            if let QueryResult::Task(t) = core.query(Query::EntityById(id)).await? {
                if !t.state.can_transition_to(&next) {
                    superseded.insert(id);
                }
            }
        }
        let mut settled = BTreeSet::new();
        for (id, deleted) in tombstones(&self.replayed) {
            if is_deleted(core, id).await? == Some(deleted) {
                settled.insert(id);
            }
        }
        // A single tombstone write is the whole command, whatever its kind.
        if !matches!(self.replayed, Command::BulkTasks(_)) && !settled.is_empty() {
            return Ok(None);
        }
        Ok(self
            .without(&superseded, Part::Ending)
            .and_then(|pair| pair.without(&settled, Part::Row)))
    }
}

/// The state `cmd` would move each task to, for the tasks it moves.
fn endings(cmd: &Command) -> Vec<(EntityRef, TaskState)> {
    let of = |item: &BulkTaskItem| match &item.action {
        BulkTaskAction::Complete => Some((item.id, TaskState::Done)),
        BulkTaskAction::Update(patch) => patch.state.clone().map(|s| (item.id, s)),
        _ => None,
    };
    match cmd {
        Command::BulkTasks(items) => items.iter().filter_map(of).collect(),
        Command::Triage { ids, action } => match triaged_to(action) {
            Some(state) => ids.iter().map(|id| (*id, state.clone())).collect(),
            None => Vec::new(),
        },
        _ => BulkTaskItem::of_command(cmd)
            .as_ref()
            .and_then(of)
            .into_iter()
            .collect(),
    }
}

/// The state a triage action moves its tasks to, if it moves them.
const fn triaged_to(action: &TriageAction) -> Option<TaskState> {
    match action {
        TriageAction::AlreadyDone { .. } => Some(TaskState::Done),
        TriageAction::Drop { .. } => Some(TaskState::Cancelled),
        TriageAction::Defer { .. } | TriageAction::Keep => None,
    }
}

/// The entities `cmd` deletes (`true`) or restores (`false`).
fn tombstones(cmd: &Command) -> Vec<(EntityRef, bool)> {
    match cmd {
        Command::BulkTasks(items) => items
            .iter()
            .filter_map(|item| match item.action {
                BulkTaskAction::Delete => Some((item.id, true)),
                BulkTaskAction::Restore => Some((item.id, false)),
                _ => None,
            })
            .collect(),
        Command::Restore(id) => vec![(*id, false)],
        Command::DeleteTask(id)
        | Command::DeleteStream { id, .. }
        | Command::DeleteContext(id)
        | Command::DeleteRoutine(id)
        | Command::DeleteSavedView(id)
        | Command::DeletePlace(id)
        | Command::DeleteShift(id)
        | Command::DetachFile(id) => vec![(*id, true)],
        Command::DeleteBlock { id, scope } if scope.key().is_none() => vec![(*id, true)],
        _ => Vec::new(),
    }
}

/// Whether the vault holds `id` deleted, for the kinds a step deletes or
/// restores.
async fn is_deleted(core: &Core, id: EntityRef) -> Result<Option<bool>, CoreError> {
    Ok(match core.query(Query::EntityById(id)).await? {
        QueryResult::Task(t) => Some(t.deleted),
        QueryResult::Stream(s) => Some(s.deleted),
        QueryResult::Context(c) => Some(c.deleted),
        QueryResult::Routine(r) => Some(r.deleted),
        QueryResult::Blocks(b) => b.first().map(|b| b.block.deleted),
        QueryResult::Attachments(a) => a.first().map(|a| a.deleted),
        QueryResult::SavedViews(v) => v.first().map(|v| v.deleted),
        QueryResult::Places(p) => p.first().map(|p| p.deleted),
        QueryResult::Shifts(s) => s.first().map(|s| s.deleted),
        _ => None,
    })
}

/// `cmd` without `part` of the tasks `ids`, or `None` when nothing is left:
/// the engine refuses a command over no task.
fn without(cmd: Command, ids: &BTreeSet<EntityRef>, part: Part) -> Option<Command> {
    if ids.is_empty() {
        return Some(cmd);
    }
    let left = |mut named: Vec<EntityRef>| {
        named.retain(|id| !ids.contains(id));
        (!named.is_empty()).then_some(named)
    };
    let whole = part == Part::Row;
    match cmd {
        Command::BulkTasks(items) => {
            let items: Vec<_> = items
                .into_iter()
                .filter_map(|item| item_without(item, ids, part))
                .collect();
            (!items.is_empty()).then_some(Command::BulkTasks(items))
        }
        Command::Triage { ids, action } if whole || triaged_to(&action).is_some() => {
            Some(Command::Triage {
                ids: left(ids)?,
                action,
            })
        }
        Command::MarkTriaged { ids } if whole => Some(Command::MarkTriaged { ids: left(ids)? }),
        Command::ReturnToInbox { ids } if whole => Some(Command::ReturnToInbox { ids: left(ids)? }),
        Command::MoveTasks { ids, after, before } if whole => Some(Command::MoveTasks {
            ids: left(ids)?,
            after,
            before,
        }),
        cmd => match BulkTaskItem::of_command(&cmd) {
            Some(item) if ids.contains(&item.id) => {
                item_without(item, ids, part).map(|item| item.as_command())
            }
            _ => Some(cmd),
        },
    }
}

/// [`without`], for one item of a bulk command.
fn item_without(item: BulkTaskItem, ids: &BTreeSet<EntityRef>, part: Part) -> Option<BulkTaskItem> {
    if !ids.contains(&item.id) {
        return Some(item);
    }
    if part == Part::Row {
        return None;
    }
    let action = match item.action {
        BulkTaskAction::Complete => return None,
        BulkTaskAction::Update(patch) => {
            let patch = TaskPatch {
                state: None,
                completed_at: None,
                cancel_reason: None,
                ..*patch
            };
            if writes_nothing(&patch) {
                return None;
            }
            BulkTaskAction::Update(Box::new(patch))
        }
        other => other,
    };
    Some(BulkTaskItem {
        id: item.id,
        action,
    })
}

/// Whether `patch` names no field. Every field is listed, so one added to
/// [`TaskPatch`] does not compile here until it is.
const fn writes_nothing(patch: &TaskPatch) -> bool {
    matches!(
        patch,
        TaskPatch {
            title: None,
            body: None,
            stream_id: None,
            contexts: None,
            state: None,
            priority: None,
            energy: None,
            estimated_duration_s: None,
            planned_at: None,
            target_at: None,
            hard_due_at: None,
            scheduling_constraints: None,
            blocked_by: None,
            assignee: None,
            reminder_lead_s: None,
            archived: None,
            sort_order: None,
            late_acknowledged_at: None,
            completed_at: None,
            cancel_reason: None,
        }
    )
}
