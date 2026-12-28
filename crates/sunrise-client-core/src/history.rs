//! A session's undo history against a live vault.
//!
//! [`crate::undo`] builds an inverse from rows it is handed; this module is
//! the rest of what a client needs to offer undo: the two stacks and the rule
//! that binds them, the rows read **from the vault** before a write lands, and
//! the replay that leaves what other devices have since taken over. It used to
//! live in the `UniFFI` seam, where only the Apple clients could reach it.
//!
//! # Undo is a new write
//!
//! * Undoing a completion is a re-open op. It converges like any other write,
//!   and a device undoing a field another has since changed writes over it, as
//!   a manual edit would. An ending or a deletion is taken back only while it
//!   is the one this device wrote, and a write the engine refuses is not
//!   forced: those rows leave the step, and the user is told how many
//!   ([`ReplayedStep`]).
//! * **Undoing a create deletes what it made**, and that step is recorded
//!   *after* the write rather than before it — the id to delete is the one the
//!   core just minted, and it does not exist a moment earlier. Redoing it
//!   restores that entity, with whatever another device has written to it
//!   since, so the steps after it still name it. Only an attachment is made
//!   again; see [`crate::undo::redo_of_create`].
//! * **Undoing a delete restores the entity** (`Command::Restore`, ADR-0065
//!   §3), a later write of `deleted = false`. A stream comes back with the
//!   items its deletion moved out, but for those moved or deleted since
//!   (`Command::RestoreStream`). A step that cannot be inverted
//!   (a conflict resolution, a detached attachment) is refused with
//!   [`NotUndoable::Unsupported`] rather than accepted with an undo that
//!   would silently do nothing.
//!
//! The rows the inverse is read from come from the **vault**, not from
//! whatever the client happens to be holding. [`crate::undo::EntityLookup`] was written as
//! a lookup precisely so each client could supply its own rows; the vault is
//! both the nearest and the most honest source, and it means a row that has
//! scrolled off screen is still undoable.
//!
//! The history is session-scoped and deliberately not persisted: an inverse
//! command is only meaningful against the vault state it was read from. It is
//! also **not** synced — undo is this device's record of what *it* did.

use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

use sunrise_core::{
    BulkTaskAction, BulkTaskItem, Command, CommandResult, Core, CoreError, Facet, PlanCommitResult,
    PlanError, Query, QueryResult, Submitted,
};
use sunrise_domain::planner::{PlanDiff, PlanPosition};
use sunrise_domain::{DeferTarget, SunriseTime, Task, TaskPatch, TriageAction};
use sunrise_id::{EntityKind, EntityRef};

mod occurrence;
pub mod persist;
mod reconcile;
mod rows;

use self::occurrence::{also_restoring, occurrence_of, skips_nothing, task_of};
use self::reconcile::{
    entry_of, facets, held_home, hold_created, homes, is_skip, pairs, putting_back, renewed,
    replay, Facets, Part, Renewed, Replayed,
};

pub use self::rows::{snapshot_for, VaultRows};
use crate::undo::{invert, invert_create, is_create, Held, NotUndoable, UndoEntry, MAX_DEPTH};

/// The two stacks, and the rule that binds them.
#[derive(Debug, Default, Clone)]
pub struct UndoStacks {
    done: Vec<UndoEntry>,
    undone: Vec<UndoEntry>,
}

/// What can be undone or redone right now, by label.
///
/// Labels rather than booleans: a menu item reading "Undo complete “Renew
/// passport”" is the difference between an undo the user trusts and one they
/// try in order to find out what it does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UndoLabels {
    /// Label of the step an undo would reverse, if there is one.
    pub undo: Option<String>,
    /// Label of the step a redo would replay, if there is one.
    pub redo: Option<String>,
}

/// What an undo or a redo did with one step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayedStep {
    /// The step's label.
    pub label: String,
    /// Whether anything was written. When nothing was, the step is spent and
    /// left nothing to replay the other way, and a client must not say it was
    /// undone.
    pub wrote: bool,
    /// How many rows were left as they are, in whole or in part: ended,
    /// deleted or restored since by another write, already as the step would
    /// leave them, or refused by the vault as it stands.
    pub left_out: usize,
    /// Whether a stream was brought back and nothing put back in it, because
    /// the step does not say what its deletion had moved out. Only a step an
    /// earlier build wrote to an undo file is like that.
    pub stream_alone: bool,
}

impl UndoStacks {
    /// Record a step. Clears the redo stack: once a new write lands, the
    /// branch that was undone is no longer reachable, and offering to "redo"
    /// into it would replay a command built against a vault that has moved.
    pub fn push(&mut self, entry: UndoEntry) {
        self.undone.clear();
        self.push_done(entry);
    }

    /// The most recent step, off the undo stack.
    pub fn take_undo(&mut self) -> Option<UndoEntry> {
        self.done.pop()
    }

    /// The most recently undone step, off the redo stack.
    pub fn take_redo(&mut self) -> Option<UndoEntry> {
        self.undone.pop()
    }

    /// A step that was just undone, ready to be replayed. Stored flipped, so
    /// a redo submits its `backward` exactly as an undo does.
    pub fn push_undone(&mut self, entry: UndoEntry) {
        self.undone.push(entry.flipped());
    }

    /// A step that was just redone, back on the undo stack. Deliberately does
    /// **not** clear the redo stack — a redo is not a new branch.
    pub fn push_redone(&mut self, entry: UndoEntry) {
        self.push_done(entry.flipped());
    }

    /// A step whose undo failed, back on top of the undo stack as it
    /// was, for the user to try again.
    fn put_back_undo(&mut self, entry: UndoEntry) {
        self.push_done(entry);
    }

    /// A step whose redo failed, back on top of the redo stack.
    fn put_back_redo(&mut self, entry: UndoEntry) {
        self.undone.push(entry);
    }

    /// Hand the facets a replay wrote back to the steps that wrote those
    /// values first: undoing a reopen puts back the completion before it, and
    /// that completion can still be undone.
    fn renew(&mut self, renewed: &[Renewed]) {
        let steps = self.done.iter_mut().chain(&mut self.undone);
        for held in steps.flat_map(|step| &mut step.held) {
            for r in renewed {
                if (held.id, held.facet) != (r.id, r.facet) {
                    continue;
                }
                for mark in [&mut held.wrote, &mut held.replaced] {
                    if *mark == r.from {
                        mark.clone_from(&r.to);
                    }
                }
            }
        }
    }

    /// What the steps hold.
    fn watched(&self) -> Facets {
        let steps = self.done.iter().chain(&self.undone);
        let held = steps.flat_map(|step| &step.held);
        held.map(|h| (h.id, h.facet)).collect()
    }

    /// The labels of the two tops.
    #[must_use]
    pub fn labels(&self) -> UndoLabels {
        UndoLabels {
            undo: self.done.last().map(|e| e.label.clone()),
            redo: self.undone.last().map(|e| e.label.clone()),
        }
    }

    fn push_done(&mut self, entry: UndoEntry) {
        if self.done.len() == MAX_DEPTH {
            self.done.remove(0);
        }
        self.done.push(entry);
    }
}

/// Build the step that undoes `cmds`, or say why it cannot be built.
///
/// # Errors
/// [`NotUndoable`] when a command has no inverse, and
/// [`NotUndoable::Unsupported`] when the rows could not be read: a read that
/// failed is not evidence the command is irreversible, but it is evidence this
/// step cannot be trusted to reverse — the same answer as far as the user is
/// concerned, and the honest one.
pub async fn record(
    core: &Core,
    label: String,
    cmds: Vec<Command>,
) -> Result<UndoEntry, NotUndoable> {
    let rows = snapshot_for(core, &cmds)
        .await
        .map_err(|_| NotUndoable::Unsupported)?;
    for cmd in &cmds {
        if skips_nothing(core, cmd).await {
            return Err(NotUndoable::Unsupported);
        }
    }
    let backward = invert(&rows, &cmds)?;
    Ok(UndoEntry {
        label,
        forward: cmds,
        backward,
        held: Vec::new(),
    })
}

/// Build the step that undoes a create, from the id the core just minted.
///
/// The mirror image of [`record`], and the ordering is inverted for the same
/// reason it is fixed there: an edit's inverse reads values the write is about
/// to overwrite, so it must be built *first*; a create's inverse names an
/// entity that does not exist until the write lands, so it can only be built
/// *after*. `created` is the `CommandResult::entity` of that write.
///
/// # Errors
/// [`NotUndoable`] when `cmd` is not a create this crate can invert.
pub fn record_create(
    label: String,
    cmd: Command,
    created: EntityRef,
) -> Result<UndoEntry, NotUndoable> {
    let backward = vec![invert_create(&cmd, created)?];
    Ok(UndoEntry {
        label,
        forward: vec![cmd],
        backward,
        held: Vec::new(),
    })
}

/// One session's undo history: the stacks, behind a lock so a client can
/// share it across the tasks that submit.
#[derive(Debug, Default)]
pub struct UndoHistory {
    stacks: Mutex<UndoStacks>,
}

impl UndoHistory {
    /// An empty history.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Submit one command **and record how to reverse it**.
    ///
    /// A command with no inverse is still **submitted** — refusing the write
    /// because it cannot be undone would be a worse client — and the second
    /// half of the answer says why nothing went on the stack.
    ///
    /// A command that changed nothing ([`CommandResult::logged_nothing`]) is a
    /// quiet success: no step, no refusal, and the redo stack is left alone. A
    /// step for it would be an undo that visibly does nothing. One that
    /// changed some of the tasks it named is a step over those
    /// ([`CommandResult::unchanged`]).
    ///
    /// # Errors
    /// Whatever the submit raises; nothing is recorded then.
    pub async fn submit(
        &self,
        core: &Core,
        cmd: Command,
        label: String,
    ) -> Result<(CommandResult, Option<NotUndoable>), CoreError> {
        // A create is recorded *after* the write and everything else *before*
        // it, and neither order is a preference: an edit's inverse reads the
        // values the write is about to overwrite, and a create's inverse names
        // the entity the write is about to mint.
        let (res, entry) = if is_create(&cmd) {
            let res = self.submit_marked(core, cmd.clone(), &[]).await?.result;
            let mut recorded = record_create(label, cmd, res.entity);
            if let Ok(entry) = &mut recorded {
                // Held as a redo's create is: facing the way it was written.
                let mut written = entry.clone().flipped();
                hold_created(core, &mut written).await;
                entry.held = written.held;
            }
            (res, recorded)
        } else {
            // Read before write. The order is the whole correctness argument.
            let recorded = record(core, label, vec![cmd.clone()]).await;
            let mut written = facets(&cmd);
            written.extend(homes(&cmd));
            let mut found = None;
            if is_skip(&cmd) {
                if let Some((_, _, task)) = occurrence_of(core, &cmd).await {
                    written = vec![(task, Facet::Deletion), (task, Facet::Ending)];
                    found = task_of(core, task).await;
                }
            }
            let done = self.submit_marked(core, cmd, &written).await?;
            if recorded.is_ok() && done.result.logged_nothing() {
                return Ok((done.result, None));
            }
            let entry = match recorded {
                Ok(entry) => match (entry_of_changes(core, entry, &done).await, found) {
                    (Ok(entry), Some(found)) => also_restoring(core, entry, &found).await,
                    (entry, _) => entry,
                },
                Err(refusal) => Err(refusal),
            };
            (done.result, entry)
        };
        let not_undoable = entry.map(|entry| self.lock().push(entry)).err();
        Ok((res, not_undoable))
    }

    /// Commit the previewed plan `diff`, which moves tasks only, and record it
    /// as one step. Its undo puts back the plan each task had, as the undo of
    /// any other edit does, and a deferral it counted stays counted.
    ///
    /// The planner's own undo ([`Core::plan_undo`]) is a session's; this is
    /// for a client whose undo is this history, across processes.
    ///
    /// # Errors
    /// As [`Core::plan_commit`]; nothing is recorded then.
    pub async fn commit_plan(
        &self,
        core: &Core,
        diff: &PlanDiff,
        label: String,
    ) -> Result<(PlanCommitResult, Option<NotUndoable>), PlanError> {
        // Read before write, as every edit is.
        let recorded = record(core, label, vec![moved_tasks(diff)]).await;
        let done = core.plan_commit(diff.id)?;
        let not_undoable = match recorded {
            _ if done.moved == 0 => None,
            Ok(entry) => {
                self.lock().push(entry);
                None
            }
            Err(refusal) => Some(refusal),
        };
        Ok((done, not_undoable))
    }

    /// Submit `cmd`, with the marks of what it writes before and after it.
    /// Of the older steps' it changed, only a routine's occurrences stay theirs,
    /// as when deleting the routine takes back the one a step gave back.
    async fn submit_marked(
        &self,
        core: &Core,
        cmd: Command,
        written: &[(EntityRef, Facet)],
    ) -> Result<Submitted, CoreError> {
        let all = self.marks_for(&cmd, written);
        let mut done = core.submit_marked(cmd, &all).await?;
        let before = done.before.split_off(written.len());
        let after = done.after.split_off(written.len());
        let moved: Vec<_> = renewed(sunrise_core::moved_marks(before, after)).collect();
        self.lock().renew(&moved);
        Ok(done)
    }

    /// The facets whose marks are read around `cmd`: those it has `written`,
    /// then, for a routine's command alone, what the steps hold of the tasks.
    fn marks_for(&self, cmd: &Command, written: &[(EntityRef, Facet)]) -> Vec<(EntityRef, Facet)> {
        let of_a_routine = match cmd {
            Command::CreateRoutine(_)
            | Command::UpdateRoutine { .. }
            | Command::DeleteRoutine(_)
            | Command::SkipRoutineOccurrence { .. }
            | Command::UnskipRoutineOccurrence { .. }
            | Command::MaterializeRoutines { .. } => true,
            Command::Restore(id) => id.kind() == EntityKind::Routine,
            _ => false,
        };
        if !of_a_routine {
            return written.to_vec();
        }
        let mut watched = self.lock().watched();
        watched.retain(|facet| facet.0.kind() == EntityKind::Task && !written.contains(facet));
        written.iter().copied().chain(watched).collect()
    }

    /// Reverse the most recent recorded step, or `None` when there is nothing
    /// to undo.
    ///
    /// One call takes one step. A step other devices have superseded changes
    /// nothing and is spent all the same: going on to the step before it
    /// would take back something the label never named. The rows it no longer
    /// applies to, and the ones this replay did not change, are left out of
    /// it and of the redo it leaves behind, and counted in the answer; when
    /// that is every row, there is nothing to redo.
    ///
    /// # Errors
    /// A failure that may pass, such as a storage error or a closed vault.
    /// What was not applied is put back, so the step is still there to try
    /// again. A write the vault refuses as it stands is no error: it is left
    /// out.
    pub async fn undo(&self, core: &Core) -> Result<Option<ReplayedStep>, CoreError> {
        let Some(entry) = self.lock().take_undo() else {
            return Ok(None);
        };
        let label = entry.label.clone();
        let watched = self.lock().watched();
        let replayed = replay(core, entry, &watched).await;
        self.settle(
            label,
            replayed,
            UndoStacks::push_undone,
            UndoStacks::put_back_undo,
        )
    }

    /// Replay the most recently undone step, or `None`.
    ///
    /// # Errors
    /// As [`Self::undo`].
    pub async fn redo(&self, core: &Core) -> Result<Option<ReplayedStep>, CoreError> {
        let Some(entry) = self.lock().take_redo() else {
            return Ok(None);
        };
        let label = entry.label.clone();
        let watched = self.lock().watched();
        let replayed = replay(core, entry, &watched).await;
        self.settle(
            label,
            replayed,
            UndoStacks::push_redone,
            UndoStacks::put_back_redo,
        )
    }

    /// File what a replay left: the applied part on the other side by
    /// `push`, a failed part where it was by `put_back`.
    fn settle(
        &self,
        label: String,
        replayed: Replayed,
        push: fn(&mut UndoStacks, UndoEntry),
        put_back: fn(&mut UndoStacks, UndoEntry),
    ) -> Result<Option<ReplayedStep>, CoreError> {
        let step = ReplayedStep {
            label,
            wrote: replayed.applied.is_some(),
            left_out: replayed.left_out.len(),
            stream_alone: replayed.stream_alone,
        };
        let mut stacks = self.lock();
        stacks.renew(&replayed.renewed);
        if let Some(applied) = replayed.applied {
            push(&mut stacks, applied);
        }
        if let Some((rest, e)) = replayed.failed {
            put_back(&mut stacks, rest);
            return Err(e);
        }
        Ok(Some(step))
    }

    /// What can be undone or redone right now, for the menu.
    #[must_use]
    pub fn labels(&self) -> UndoLabels {
        self.lock().labels()
    }

    /// A history that carries on from `stacks`: what a client whose session
    /// spans processes read back with [`persist::from_json`].
    #[must_use]
    pub fn from_stacks(stacks: UndoStacks) -> Self {
        Self {
            stacks: Mutex::new(stacks),
        }
    }

    /// The stacks as they stand, for [`persist::to_json`].
    #[must_use]
    pub fn snapshot(&self) -> UndoStacks {
        self.lock().clone()
    }

    /// The stacks. A panic while they were held cannot leave them torn — every
    /// mutation is one `Vec` operation — so a poisoned lock is still read.
    fn lock(&self) -> std::sync::MutexGuard<'_, UndoStacks> {
        self.stacks.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `entry`, recorded before its command was submitted, as the step of what
/// `done` says the command changed: the rows it left alone, and an ending it
/// did not write, are in neither its undo nor its redo. The undo of a stream's
/// deletion names what the deletion moved out.
///
/// # Errors
/// [`NotUndoable::Unsupported`] when the keys a move wrote cannot be read
/// back, or when no row is left.
async fn entry_of_changes(
    core: &Core,
    mut entry: UndoEntry,
    done: &Submitted,
) -> Result<UndoEntry, NotUndoable> {
    for cmd in &mut entry.forward {
        let written: fn(&Task) -> TaskPatch = match cmd {
            Command::MoveTasks { .. } => key_of,
            // A redo puts the plans it found back; looking again would find
            // other ones, or none.
            Command::Triage {
                action:
                    TriageAction::Defer {
                        to: DeferTarget::NextFreeSlot,
                    },
                ..
            } => plan_of,
            _ => continue,
        };
        if let Command::MoveTasks { ids, .. } | Command::Triage { ids, .. } = cmd {
            *cmd = holding(core, ids, written)
                .await
                .map_err(|_| NotUndoable::Unsupported)?;
        }
    }
    let unchanged: BTreeSet<_> = done.result.unchanged.iter().copied().collect();
    let mut kept_endings = BTreeSet::new();
    let mut held = Vec::new();
    for (before, after) in done.before.iter().zip(&done.after) {
        if before.mark != after.mark {
            held.push(Held {
                id: after.id,
                facet: after.facet,
                wrote: after.mark.clone(),
                replaced: before.mark.clone(),
            });
        } else if after.facet == Facet::Ending {
            kept_endings.insert(after.id);
        }
    }
    let items: Vec<_> = done.rehomed.iter().map(|(was, _)| was.id).collect();
    held.extend(done.rehomed.iter().cloned().map(held_home));
    let kept = pairs(entry.backward, entry.forward)
        .into_iter()
        .map(|mut pair| {
            if let Some(back) = putting_back(&pair.reverse, items.iter().copied()) {
                pair.replayed = back;
            }
            pair
        })
        .filter_map(|pair| pair.without(&unchanged, Part::Row))
        .filter_map(|pair| pair.without(&kept_endings, Part::Ending))
        .collect();
    entry_of(entry.label, kept, held).ok_or(NotUndoable::Unsupported)
}

/// The manual-order key `task` holds: what redoes a move. Moving the tasks
/// again would compute keys for whichever of them are left in the step, and
/// put them out of order with the rest.
fn key_of(task: &Task) -> TaskPatch {
    TaskPatch {
        sort_order: Some(task.sort_order.clone()),
        ..TaskPatch::default()
    }
}

/// The plan `task` holds.
fn plan_of(task: &Task) -> TaskPatch {
    TaskPatch {
        planned_at: Some(task.planned_at.clone()),
        ..TaskPatch::default()
    }
}

/// What `ids` hold now of what `written` reads, as the command that writes it.
async fn holding(
    core: &Core,
    ids: &[EntityRef],
    written: fn(&Task) -> TaskPatch,
) -> Result<Command, CoreError> {
    let mut items = Vec::with_capacity(ids.len());
    for id in ids {
        if let QueryResult::Task(t) = core.query(Query::EntityById(*id)).await? {
            items.push(BulkTaskItem {
                id: *id,
                action: BulkTaskAction::Update(Box::new(written(&t))),
            });
        }
    }
    Ok(Command::BulkTasks(items))
}

/// Each task `diff` moves, given the plan the diff gives it.
fn moved_tasks(diff: &PlanDiff) -> Command {
    let moves = diff.moves.iter().map(|m| (m.item, m.after.clone()));
    let lanes = diff
        .unscheduled
        .iter()
        .map(|u| (u.item, PlanPosition::Day(u.day)));
    let items = moves.chain(lanes).map(|(id, after)| BulkTaskItem {
        id,
        action: BulkTaskAction::Update(Box::new(TaskPatch {
            planned_at: Some(match after {
                PlanPosition::Slot { start, .. } => Some(start),
                PlanPosition::Day(date) => Some(SunriseTime::all_day(date)),
                PlanPosition::Unplanned => None,
            }),
            ..TaskPatch::default()
        })),
    });
    Command::BulkTasks(items.collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_core::Mark;

    fn entry(label: &str) -> UndoEntry {
        UndoEntry {
            label: label.to_owned(),
            forward: Vec::new(),
            backward: Vec::new(),
            held: Vec::new(),
        }
    }

    fn id(n: u8) -> EntityRef {
        EntityRef::new(EntityKind::Task, [n; 16])
    }

    #[test]
    fn a_new_step_clears_the_redo_stack_but_a_redo_does_not() {
        let mut s = UndoStacks::default();
        s.push(entry("a"));
        let a = s.take_undo().unwrap();
        s.push_undone(a);
        assert_eq!(s.labels().redo.as_deref(), Some("a"));

        let a = s.take_redo().unwrap();
        s.push_redone(a);
        assert_eq!(s.labels().undo.as_deref(), Some("a"));

        let a = s.take_undo().unwrap();
        s.push_undone(a);
        s.push(entry("b"));
        assert_eq!(
            s.labels(),
            UndoLabels {
                undo: Some("b".into()),
                redo: None
            }
        );
    }

    #[test]
    fn the_undo_stack_is_bounded_and_drops_the_oldest() {
        let mut s = UndoStacks::default();
        for n in 0..=MAX_DEPTH {
            s.push(entry(&n.to_string()));
        }
        let mut seen = 0;
        let mut last = None;
        while let Some(e) = s.take_undo() {
            seen += 1;
            last = Some(e.label);
        }
        assert_eq!(seen, MAX_DEPTH);
        assert_eq!(last.as_deref(), Some("1"), "step 0 fell off the bottom");
    }

    /// An undone step is stored flipped, so a redo submits its `backward`
    /// exactly as an undo does.
    #[test]
    fn an_undone_step_is_stored_facing_the_other_way() {
        let mut s = UndoStacks::default();
        s.push(UndoEntry {
            label: "x".into(),
            forward: vec![Command::CompleteTask(id(1))],
            backward: Vec::new(),
            held: Vec::new(),
        });
        let e = s.take_undo().unwrap();
        s.push_undone(e);
        let r = s.take_redo().unwrap();
        assert!(r.forward.is_empty());
        assert!(matches!(r.backward.as_slice(), [Command::CompleteTask(_)]));
    }

    #[test]
    fn a_delete_records_nothing_and_says_why() {
        assert_eq!(
            record_create("x".into(), Command::DeleteTask(id(1)), id(1)).unwrap_err(),
            NotUndoable::Unsupported
        );
    }

    /// A failure part-way splits the step: what was applied can be redone, and
    /// the rest is still there to undo.
    #[test]
    fn a_failure_part_way_keeps_both_halves() {
        let history = UndoHistory::new();
        let replayed = Replayed {
            applied: Some(entry("step")),
            failed: Some((entry("step"), CoreError::Closed)),
            ..Replayed::default()
        };
        let step = history.settle(
            "step".into(),
            replayed,
            UndoStacks::push_undone,
            UndoStacks::put_back_undo,
        );
        assert!(matches!(step, Err(CoreError::Closed)));
        assert_eq!(
            history.labels(),
            UndoLabels {
                undo: Some("step".into()),
                redo: Some("step".into()),
            }
        );
    }

    /// Two lookups, before and after, are made for each facet named here, so a
    /// command that is no routine's names only its own, however much the older
    /// steps hold.
    #[test]
    fn only_a_routines_command_looks_up_what_older_steps_hold() {
        let mut step = entry("delete a stream");
        step.held = (0..200)
            .map(|n| Held {
                id: id(n),
                facet: Facet::Home,
                wrote: Mark::default(),
                replaced: Mark::default(),
            })
            .collect();
        let mut stacks = UndoStacks::default();
        stacks.push(step);
        let history = UndoHistory::from_stacks(stacks);
        let routine = EntityRef::new(EntityKind::Routine, [1; 16]);
        let looked_up = |cmd: Command| history.marks_for(&cmd, &facets(&cmd)).len();
        assert_eq!(looked_up(Command::CompleteTask(id(1))), 1);
        assert_eq!(looked_up(Command::Restore(id(1))), 1);
        assert_eq!(looked_up(Command::DeleteRoutine(routine)), 201);
        assert_eq!(looked_up(Command::Restore(routine)), 201);
        let skip = Command::SkipRoutineOccurrence {
            id: routine,
            occurrence_key: "2026-01-01".into(),
        };
        assert_eq!(looked_up(skip), 200);
    }

    #[test]
    fn an_empty_history_offers_nothing() {
        assert_eq!(UndoHistory::new().labels(), UndoLabels::default());
    }
}
