//! The Task command path and reads of the `tasks` table.
//!
//! Task ops are sealed under their key domain (ADR-0046 §2): their owning
//! Stream's, or the private domain's for a task with no stream, never the
//! meta stream's. So a Task's `seq` advances with the domain it lives in.
//!
//! The read spans more than one table on purpose: a Task's contexts, its
//! blockers and its search-index rows are written and re-read together with the
//! row itself, so they are one unit of work rather than five. `read_task` is
//! that unit's shared read, and is reached from five other modules. The write
//! half is the merge's (`merge::rows`): a command appends its op and folds it.

use super::block::read_task_blocks;
use super::ids::{
    blob16, decode_unknowns, domain_bytes, home_of, ms_to_ts, parse_energy, parse_task_state,
    require_kind, time_from_parts,
};
use super::routine::{read_routine, StreakWrite};
use super::snapshot::in_tx;
use super::write::Appended;
use super::{Engine, EngineError, META_STREAM};
use crate::commands::{BulkTaskAction, BulkTaskItem, CommandResult};
use crate::inner_op::InnerOp;
use rusqlite::{params, OptionalExtension};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use sunrise_domain::{
    resolve_cycles, violations_by_severity, DependencyGraph, NoteBody, Routine, ScheduleConstraint,
    StreakOutcome, SunriseTime, SuppressedEdge, Task, TaskDraft, TaskPatch, TaskState,
    ValidationError,
};
use sunrise_id::{EntityKind, EntityRef};
use sunrise_storage::Db;

impl Engine {
    pub(super) fn create_task(
        &self,
        db: &mut Db,
        d: TaskDraft,
    ) -> Result<CommandResult, EngineError> {
        d.validate(&self.device_zone())?;
        let now_ms = self.clock.now_ms();
        let task_id = self.fresh_id(EntityKind::Task, now_ms);
        self.create_task_at(db, task_id, d, now_ms)
    }

    /// Create the Task one external row maps onto, at the id
    /// [`sunrise_domain::imported_task_id`] derives from `(source,
    /// external_id)`; see
    /// [`Command::ImportTask`](crate::commands::Command::ImportTask).
    ///
    /// Refused with `Invalid` when a task already holds that id, deleted or
    /// not: a re-import is an update, which the caller writes as one.
    pub(super) fn import_task(
        &self,
        db: &mut Db,
        source: &str,
        external_id: &str,
        d: TaskDraft,
    ) -> Result<CommandResult, EngineError> {
        if external_id.trim().is_empty() {
            return Err(EngineError::Invalid(
                "import: a task needs an external id".into(),
            ));
        }
        d.validate(&self.device_zone())?;
        let task_id = sunrise_domain::imported_task_id(source, external_id);
        if read_task(db.conn(), task_id.bytes())?.is_some() {
            return Err(EngineError::Invalid(format!(
                "import: task {task_id} already exists; update it instead"
            )));
        }
        let now_ms = self.clock.now_ms();
        self.create_task_at(db, task_id, d, now_ms)
    }

    /// The write half of a create: `d`, already validated, as a new Task at
    /// `task_id`.
    fn create_task_at(
        &self,
        db: &mut Db,
        task_id: EntityRef,
        d: TaskDraft,
        now_ms: u64,
    ) -> Result<CommandResult, EngineError> {
        let stream = home_of(d.stream_id)?;
        let mut task = Task::from_draft(task_id, ms_to_ts(now_ms.cast_signed()), d);
        task.stream_id = stream;

        // Scheduling gate: a `hard` constraint violated by this `scheduled_at`
        // rejects the create outright; `soft` ones ride back on the result.
        let soft_violations = self.check_schedule_constraints(&task)?;
        let warnings = task.ordering_warnings(
            &self.device_zone(),
            &super::day_schedule::schedule_in(db.conn())?,
        );

        let op = InnerOp::TaskCreate(task);
        let domain = domain_bytes(stream);
        let done = db.with_tx(|tx| self.append_and_fold(tx, &op, &domain, now_ms))?;
        let (op_id, seq) = (done.op_id, done.seq);

        Ok(
            CommandResult::new(task_id, Some(TaskState::Todo), op_id, seq)
                .with_soft_violations(soft_violations)
                .with_ordering_warnings(warnings),
        )
    }

    pub(super) fn update_task(
        &self,
        db: &mut Db,
        id: EntityRef,
        patch: TaskPatch,
    ) -> Result<CommandResult, EngineError> {
        let now_ms = self.clock.now_ms();
        let write = self.plan_update(db.conn(), id, patch, now_ms)?;
        // Routine streak: the *first* pending -> done transition of an
        // occurrence moves the counter. `record_occurrence_completion` owns the
        // grace-window / forgiveness / idempotency rules and reports
        // `Duplicate` when this occurrence was already counted, in which case
        // no routine op is emitted at all.
        let streak = if write.completes {
            self.streak_advance(db, &write.task, now_ms)?
        } else {
            None
        };
        let done = db.with_tx(|tx| -> rusqlite::Result<Appended> {
            // The streak advance is a routine op in the SAME transaction, so
            // the counter can never diverge from the completion that caused it.
            // Each op is folded with its own stamp, the one every peer folds it
            // with. The two are one group, so no replica shows the completion
            // without its streak key, and the advance is a `Patch` adding the
            // occurrence's key, which a concurrent completion of another
            // occurrence cannot lose (#331).
            let mut members = vec![write.op()];
            if let Some(streak) = &streak {
                if let Some(routine) = streak.op_in(tx)? {
                    members.push((routine, META_STREAM));
                }
            }
            let done = self.append_and_fold_group(tx, members, now_ms)?;
            Ok(Appended::first_of(&done))
        })?;
        Ok(write.result(done))
    }

    /// The write [`Self::update_task`] makes of `patch`, validated against
    /// the task as `conn` holds it, and not yet logged.
    #[allow(
        clippy::too_many_lines,
        reason = "its steps run in order over shared locals; splitting it is a refactor of its own"
    )]
    pub(super) fn plan_update(
        &self,
        conn: &rusqlite::Connection,
        id: EntityRef,
        patch: TaskPatch,
        now_ms: u64,
    ) -> Result<TaskWrite, EngineError> {
        require_kind(id, EntityKind::Task)?;
        let home = patch.stream_id.map(home_of).transpose()?;
        patch.validate()?;
        let mut task = read_task(conn, id.bytes())?
            .ok_or_else(|| EngineError::NotFound(format!("task {id}")))?;
        let prev_state = task.state.clone();
        let sets_done = patch.state == Some(TaskState::Done);
        // Which gates this patch has to clear. Scheduling constraints are only
        // re-evaluated when the patch actually *schedules* (per
        // docs/02-domain/scheduling-constraints.md a `hard` violation "fails
        // validation when the user schedules a Task against it") — renaming a
        // task that already sits outside its window must not be rejected.
        let touches_schedule = patch.planned_at.is_some() || patch.scheduling_constraints.is_some();
        let touches_times =
            patch.planned_at.is_some() || patch.target_at.is_some() || patch.hard_due_at.is_some();
        let touches_blockers = patch.blocked_by.is_some();

        if let Some(t) = patch.title {
            task.title = t.trim().to_string();
        }
        if let Some(b) = patch.body {
            task.body = b;
        }
        if let Some(home) = home {
            task.stream_id = home;
        }
        if let Some(cs) = patch.contexts {
            task.contexts = cs.into_iter().collect();
        }
        if let Some(state) = patch.state {
            if !task.state.can_transition_to(&state) {
                return Err(EngineError::Invalid(format!(
                    "task state {:?} cannot transition to {:?}",
                    task.state, state
                )));
            }
            let done = state == TaskState::Done;
            // A reason belongs to the drop it explains (ADR-0047 §4): any
            // move out of `cancelled` takes it away in the same write.
            if task.state == TaskState::Cancelled && state != TaskState::Cancelled {
                task.cancel_reason = None;
            }
            task.state = state;
            // The stamp belongs to the transition: a task already done keeps
            // the one it has, so completing it again changes nothing.
            if !done {
                task.completed_at = None;
            } else if prev_state != TaskState::Done {
                task.completed_at = Some(ms_to_ts(now_ms.cast_signed()).into());
            }
        }
        // What an undo puts back beside the state, over what the move above
        // gave it.
        let puts_back = patch.completed_at.is_some();
        if let Some(at) = patch.completed_at {
            task.completed_at = at;
        }
        if let Some(reason) = patch.cancel_reason {
            task.cancel_reason = reason;
        }
        if let Some(p) = patch.priority {
            task.priority = p;
        }
        if let Some(e) = patch.energy {
            task.energy = e;
        }
        if let Some(d) = patch.estimated_duration_s {
            task.estimated_duration_s = d;
        }
        if let Some(s) = patch.planned_at {
            task.planned_at = s;
        }
        if let Some(t) = patch.target_at {
            task.target_at = t;
        }
        if let Some(d) = patch.hard_due_at {
            task.hard_due_at = d;
        }
        if let Some(list) = patch.scheduling_constraints {
            task.scheduling_constraints = list;
        }
        if let Some(bs) = patch.blocked_by {
            task.blocked_by = bs.into_iter().collect();
        }
        if let Some(a) = patch.assignee {
            task.assignee = a;
        }
        if let Some(lead) = patch.reminder_lead_s {
            task.reminder_lead_s = lead;
        }
        if let Some(arch) = patch.archived {
            task.archived = arch;
        }
        if let Some(key) = patch.sort_order {
            task.sort_order = key;
        }
        if let Some(ack) = patch.late_acknowledged_at {
            task.late_acknowledged_at = ack;
        }
        // Re-check the structural invariants on the patched Task (an invalid
        // constraint list would otherwise pass silently). The order of the
        // three times is reported, never refused (ADR-0047 §1), and only
        // when the patch moved one of them: an edit of the title does not
        // re-raise a warning the user has seen.
        task.validate_invariants(&self.device_zone())?;
        let warnings = if touches_times {
            task.ordering_warnings(
                &self.device_zone(),
                &super::day_schedule::schedule_in(conn)?,
            )
        } else {
            Vec::new()
        };
        if touches_blockers {
            // Local cycle/self-block check over the dependency index, per
            // docs/02-domain/tasks.md §Validation. Deliberately local: a cycle
            // formed concurrently on two devices is broken at read time by
            // the cycle rule (`resolved_dependencies`, #333), not here.
            let graph = read_dependency_graph(conn)?;
            if graph.would_cycle(task.id, &task.blocked_by) {
                return Err(ValidationError::BlockedByCycle.into());
            }
        }
        let soft = if touches_schedule {
            let soft = self.check_schedule_constraints(&task)?;
            // The plan the user chose breaks no `hard` constraint, or it
            // would have been refused: a routine occurrence generated
            // against one is flagged until it is re-planned (#331).
            task.hard_constraint_violated = false;
            soft
        } else {
            Vec::new()
        };
        task.updated_at = ms_to_ts(now_ms.cast_signed());
        Ok(TaskWrite {
            task,
            delete: false,
            defers: false,
            // A completion put back was counted when it was made.
            completes: sets_done && !puts_back && prev_state != TaskState::Done,
            done_at_ms: None,
            soft,
            warnings,
        })
    }

    /// Evaluate a Task's `scheduled_at` against its scheduling constraints.
    ///
    /// Per `docs/02-domain/scheduling-constraints.md`: window dimensions are
    /// civil (zone-less) values pinned to instants by the **device-local**
    /// timezone for a Task, which reaches the engine through the injected
    /// [`Clock`](crate::config::Clock) rather than from ambient process state.
    /// A `hard` violation is rejected; the `soft` ones are returned so the
    /// caller can surface them.
    fn check_schedule_constraints(
        &self,
        task: &Task,
    ) -> Result<Vec<ScheduleConstraint>, EngineError> {
        let (hard, soft) = constraint_violations(task, &self.device_zone());
        if !hard.is_empty() {
            return Err(ValidationError::HardScheduleConstraint.into());
        }
        Ok(soft)
    }

    /// Every open, planned task whose plan violates a `hard` scheduling
    /// constraint for a reader in `reader`, by id.
    ///
    /// What a zone change re-evaluates (#333, `docs/10-cross-cutting/time.md`
    /// §7): a floating plan moves with the reader, so a window it kept in one
    /// zone it can break in another, and a window a DST gap empties breaks
    /// every plan inside it. A violation is reported, never repaired: nothing
    /// stored is rewritten.
    ///
    /// # Errors
    /// Storage.
    #[allow(
        clippy::unused_self,
        reason = "`Core` reads it through the engine it holds (`core/mod.rs`); the receiver keeps \
                  that call shape"
    )]
    pub(crate) fn hard_constraint_violations(
        &self,
        db: &Db,
        reader: &jiff::tz::TimeZone,
    ) -> Result<Vec<EntityRef>, EngineError> {
        let mut out: Vec<EntityRef> = super::review::read_live_tasks(db.conn())?
            .iter()
            .filter(|t| breaks_hard_constraint(t, reader))
            .map(|t| t.id)
            .collect();
        out.sort_unstable();
        Ok(out)
    }

    pub(super) fn complete_task(
        &self,
        db: &mut Db,
        id: EntityRef,
    ) -> Result<CommandResult, EngineError> {
        let patch = TaskPatch {
            state: Some(TaskState::Done),
            ..Default::default()
        };
        self.update_task(db, id, patch)
    }

    /// Set `planned_at` to `to`, of whatever kind the caller meant, and
    /// count the deferral. Neither deadline is touched (ADR-0047 §1).
    ///
    /// `docs/11-adr/0066-times-survive-travel.md` §4: the target keeps its
    /// kind (a floating "tomorrow 09:00" stays floating) and the deferral
    /// passes the same checks as any edit of `planned_at`: the structural
    /// invariants, then the `hard` scheduling constraints in the reader's
    /// zone. A plan after the hard deadline is accepted and reported
    /// (`CommandResult::ordering_warnings`).
    pub(super) fn defer_task(
        &self,
        db: &mut Db,
        id: EntityRef,
        to: SunriseTime,
    ) -> Result<CommandResult, EngineError> {
        let now_ms = self.clock.now_ms();
        let write = self.plan_defer(db.conn(), id, to, now_ms)?;
        self.emit_task_write(db, write, now_ms)
    }

    /// The write [`Self::defer_task`] makes, not yet logged.
    pub(super) fn plan_defer(
        &self,
        conn: &rusqlite::Connection,
        id: EntityRef,
        to: SunriseTime,
        now_ms: u64,
    ) -> Result<TaskWrite, EngineError> {
        require_kind(id, EntityKind::Task)?;
        let mut task = read_task(conn, id.bytes())?
            .ok_or_else(|| EngineError::NotFound(format!("task {id}")))?;
        task.planned_at = Some(to);
        // The full-state op carries the count read, plus one, so of two
        // concurrent defers written that way one count survives. In a
        // field-ops vault the defer is written as the `Patch`
        // `{"scheduled_at": {"set": ..}, "deferred_count": {"inc": 1}}`
        // (`write::as_patch`), and the counter keeps both (#334).
        task.deferred_count = task.deferred_count.saturating_add(1);
        task.validate_invariants(&self.device_zone())?;
        // Deferring *is* scheduling, so it clears the same constraint gate.
        let soft = self.check_schedule_constraints(&task)?;
        let warnings = task.ordering_warnings(
            &self.device_zone(),
            &super::day_schedule::schedule_in(conn)?,
        );
        task.updated_at = ms_to_ts(now_ms.cast_signed());
        // Logged as the `task.update` it is, the kind a peer logs it under,
        // so compaction and the history readers see one kind on every replica.
        Ok(TaskWrite {
            task,
            delete: false,
            defers: true,
            completes: false,
            done_at_ms: None,
            soft,
            warnings,
        })
    }

    pub(super) fn delete_task(
        &self,
        db: &mut Db,
        id: EntityRef,
    ) -> Result<CommandResult, EngineError> {
        let now_ms = self.clock.now_ms();
        let write = Self::plan_tombstone(db.conn(), id, true, now_ms)?;
        self.emit_task_write(db, write, now_ms)
    }

    /// The write that sets `deleted` on task `id` to `deleted`, not yet
    /// logged: a delete, or (for `false`) the restore a bulk command makes,
    /// as `Command::Restore` makes it (clarification D11). A restore of a
    /// task that is not deleted is refused, as `Command::Restore` refuses it.
    pub(super) fn plan_tombstone(
        conn: &rusqlite::Connection,
        id: EntityRef,
        deleted: bool,
        now_ms: u64,
    ) -> Result<TaskWrite, EngineError> {
        require_kind(id, EntityKind::Task)?;
        let mut task = read_task(conn, id.bytes())?
            .ok_or_else(|| EngineError::NotFound(format!("task {id}")))?;
        if !deleted && !task.deleted {
            return Err(EngineError::Invalid(format!("{id} is not deleted")));
        }
        task.deleted = deleted;
        task.updated_at = ms_to_ts(now_ms.cast_signed());
        Ok(TaskWrite {
            task,
            delete: deleted,
            defers: false,
            completes: false,
            done_at_ms: None,
            soft: Vec::new(),
            warnings: Vec::new(),
        })
    }

    /// Log and fold one planned task write, alone.
    fn emit_task_write(
        &self,
        db: &mut Db,
        write: TaskWrite,
        now_ms: u64,
    ) -> Result<CommandResult, EngineError> {
        let done = in_tx(db, |tx| {
            let Some((op, stream)) = write.op_in(self, tx)? else {
                return Ok(Appended::NOTHING);
            };
            Ok(self.append_and_fold(tx, &op, &stream, now_ms)?)
        })?;
        Ok(write.result(done))
    }

    /// [`Command::BulkTasks`](crate::commands::Command::BulkTasks): plan
    /// every item as its single command would, refuse the batch on the first
    /// refusal, then append every write, and the streak advances they make,
    /// as one group (ADR-0065 §6).
    pub(super) fn bulk_tasks(
        &self,
        db: &mut Db,
        items: Vec<BulkTaskItem>,
    ) -> Result<CommandResult, EngineError> {
        if items.is_empty() {
            return Err(EngineError::Invalid(
                "a bulk command needs at least one task".into(),
            ));
        }
        let mut seen = BTreeSet::new();
        for item in &items {
            require_kind(item.id, EntityKind::Task)?;
            if !seen.insert(item.id) {
                return Err(EngineError::Invalid(format!(
                    "{} appears twice in one bulk command",
                    item.id
                )));
            }
        }
        let now_ms = self.clock.now_ms();
        let mut writes = Vec::with_capacity(items.len());
        for item in items {
            writes.push(self.plan_item(db.conn(), item, now_ms)?);
        }
        self.commit_task_writes(db, writes, now_ms)
    }

    /// The write one item of a bulk command makes, not yet logged.
    pub(super) fn plan_item(
        &self,
        conn: &rusqlite::Connection,
        item: BulkTaskItem,
        now_ms: u64,
    ) -> Result<TaskWrite, EngineError> {
        match item.action {
            BulkTaskAction::Complete => {
                let patch = TaskPatch {
                    state: Some(TaskState::Done),
                    ..Default::default()
                };
                self.plan_update(conn, item.id, patch, now_ms)
            }
            BulkTaskAction::DeferTo(to) => self.plan_defer(conn, item.id, to, now_ms),
            BulkTaskAction::Update(patch) => self.plan_update(conn, item.id, *patch, now_ms),
            BulkTaskAction::Delete => Self::plan_tombstone(conn, item.id, true, now_ms),
            BulkTaskAction::Restore => Self::plan_tombstone(conn, item.id, false, now_ms),
        }
    }

    /// Append `writes`, already planned and validated, and the streak
    /// advances they make, as one group (ADR-0065 §6), and report the first
    /// task: the commit half of [`Self::bulk_tasks`] and of
    /// `Command::Triage`. Writes that change nothing are a success that logs
    /// nothing, as each is by its single command.
    pub(super) fn commit_task_writes(
        &self,
        db: &mut Db,
        writes: Vec<TaskWrite>,
        now_ms: u64,
    ) -> Result<CommandResult, EngineError> {
        // Two occurrences of one routine completed together each count: the
        // routine is advanced in memory once per occurrence, in item order,
        // and written once.
        // Each routine, the keys it counted on time, and whether it moved.
        let mut routines: BTreeMap<EntityRef, (Routine, Vec<String>, bool)> = BTreeMap::new();
        for write in writes.iter().filter(|w| w.completes) {
            let Some(rid) = write.task.routine_id else {
                continue;
            };
            let (routine, on_time, moved) = match routines.entry(rid) {
                Entry::Occupied(held) => held.into_mut(),
                Entry::Vacant(slot) => {
                    let Some(routine) = read_routine(db.conn(), rid.bytes())? else {
                        continue;
                    };
                    slot.insert((routine, Vec::new(), false))
                }
            };
            let done_at = write.done_at_ms.unwrap_or(now_ms);
            if let Some((key, outcome)) =
                self.advance_streak_of(routine, &write.task, done_at, now_ms)
            {
                *moved = true;
                if outcome == StreakOutcome::Incremented {
                    on_time.push(key);
                }
            }
        }
        let mut streaks = Vec::new();
        for (routine, on_time, moved) in routines.into_values() {
            if moved {
                streaks.push(StreakWrite::new(routine.id, on_time));
            }
        }
        let (done, unchanged) = in_tx(db, |tx| self.append_writes(tx, &writes, &streaks, now_ms))?;
        let soft: Vec<ScheduleConstraint> =
            writes.iter().flat_map(|w| w.soft.iter().cloned()).collect();
        let mut warnings: Vec<sunrise_domain::OrderingWarning> = writes
            .iter()
            .flat_map(|w| w.warnings.iter().copied())
            .collect();
        warnings.sort_unstable();
        warnings.dedup();
        let first = writes.into_iter().next().map(|mut w| {
            w.soft = soft;
            w.warnings = warnings;
            w
        });
        let first = first
            .ok_or_else(|| EngineError::Invalid("a bulk command needs at least one task".into()))?;
        Ok(first.result(done).with_unchanged(unchanged))
    }

    /// Append `writes`, and the streak advances they make, as one group, and
    /// fold it. Returns the first op logged, and the tasks whose write changed
    /// nothing ([`CommandResult::unchanged`]).
    pub(super) fn append_writes(
        &self,
        tx: &rusqlite::Transaction<'_>,
        writes: &[TaskWrite],
        streaks: &[StreakWrite],
        now_ms: u64,
    ) -> Result<(Appended, Vec<EntityRef>), EngineError> {
        let mut members: Vec<(InnerOp, [u8; 16])> = Vec::with_capacity(writes.len());
        // The task each leading member writes, in step with `members`.
        let mut written = Vec::with_capacity(writes.len());
        let mut unchanged = BTreeSet::new();
        for w in writes {
            if let Some(member) = w.op_in(self, tx)? {
                members.push(member);
                written.push(w.task.id);
            } else {
                unchanged.insert(w.task.id);
            }
        }
        for streak in streaks {
            if let Some(op) = streak.op_in(tx)? {
                members.push((op, META_STREAM));
            }
        }
        let done = self.append_and_fold_group(tx, members, now_ms)?;
        // `done` stops at the last member that logged an op.
        for (i, id) in written.into_iter().enumerate() {
            if done.get(i).is_none_or(|d| *d == Appended::NOTHING) {
                unchanged.insert(id);
            }
        }
        let unchanged = writes
            .iter()
            .map(|w| w.task.id)
            .filter(|id| unchanged.contains(id))
            .collect();
        Ok((Appended::first_of(&done), unchanged))
    }

    pub(super) fn promote_task(
        &self,
        db: &mut Db,
        id: EntityRef,
        stream: EntityRef,
    ) -> Result<CommandResult, EngineError> {
        require_kind(id, EntityKind::Task)?;
        let patch = TaskPatch {
            stream_id: Some(home_of(Some(stream))?),
            ..Default::default()
        };
        self.update_task(db, id, patch)
    }

    /// [`Command::MarkTriaged`](crate::commands::Command::MarkTriaged) and
    /// [`Command::ReturnToInbox`](crate::commands::Command::ReturnToInbox):
    /// set `triaged_at` to now on every task in `ids`, or clear it, as one
    /// group (ADR-0046 §3). A task that already holds the value is left
    /// alone; the batch is refused whole on an unknown or repeated id.
    pub(super) fn set_triaged(
        &self,
        db: &mut Db,
        ids: &[EntityRef],
        triaged: bool,
    ) -> Result<CommandResult, EngineError> {
        if ids.is_empty() {
            return Err(EngineError::Invalid(
                "a triage command needs at least one task".into(),
            ));
        }
        let now_ms = self.clock.now_ms();
        let mut seen = BTreeSet::new();
        let mut writes = Vec::with_capacity(ids.len());
        let mut unchanged = Vec::new();
        for id in ids {
            require_kind(*id, EntityKind::Task)?;
            if !seen.insert(*id) {
                return Err(EngineError::Invalid(format!(
                    "{id} appears twice in one triage command"
                )));
            }
            let mut task = read_task(db.conn(), id.bytes())?
                .ok_or_else(|| EngineError::NotFound(format!("task {id}")))?;
            let at = triaged.then(|| ms_to_ts(now_ms.cast_signed()));
            if task.triaged_at.is_some() == triaged {
                unchanged.push(*id);
                continue;
            }
            task.triaged_at = at;
            task.updated_at = ms_to_ts(now_ms.cast_signed());
            writes.push(TaskWrite::plain(task));
        }
        let first = ids[0];
        let (done, _) = in_tx(db, |tx| self.append_writes(tx, &writes, &[], now_ms))?;
        let state = read_task(db.conn(), first.bytes())?.map(|t| t.state);
        Ok(CommandResult::new(first, state, done.op_id, done.seq).with_unchanged(unchanged))
    }
}

/// One task write a command has planned and validated, and not yet logged:
/// the task as it will be written, and what the command reports of it.
pub(super) struct TaskWrite {
    /// The whole task, as the full-state op carries it.
    pub(super) task: Task,
    /// A `TaskDelete` rather than a `TaskUpdate`.
    delete: bool,
    /// A defer: `planned_at` and one more `deferred_count`.
    defers: bool,
    /// The task's first move to `done`, which advances its routine's streak.
    pub(super) completes: bool,
    /// When the work was done, for the streak's grace window, when that is
    /// not the command's now: a backdated completion (ADR-0047 §4).
    pub(super) done_at_ms: Option<u64>,
    /// The `soft` scheduling constraints the write violates.
    pub(super) soft: Vec<ScheduleConstraint>,
    /// The time orderings the written task breaks (ADR-0047 §1).
    pub(super) warnings: Vec<sunrise_domain::OrderingWarning>,
}

impl TaskWrite {
    /// An update of `task` that clears no gate and completes nothing: a
    /// write of a field no command gate covers, such as a manual-order key
    /// (`engine::task_order`).
    pub(super) const fn plain(task: Task) -> Self {
        Self {
            task,
            delete: false,
            defers: false,
            completes: false,
            done_at_ms: None,
            soft: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// The op and the key domain it is logged in: the task's own stream's,
    /// or the private domain's (ADR-0046 §2).
    pub(super) fn op(&self) -> (InnerOp, [u8; 16]) {
        let stream = domain_bytes(self.task.stream_id);
        let op = if self.delete {
            InnerOp::TaskDelete(self.task.clone())
        } else {
            InnerOp::TaskUpdate(self.task.clone())
        };
        (op, stream)
    }

    /// The op it is written as, built inside the command's transaction `tx`:
    /// [`Self::op`], which the write path logs as the `Patch` of the fields it
    /// changes (`write::as_patch`). A defer always writes the plan it sets,
    /// `{"scheduled_at": {"set": ..}, "deferred_count": {"inc": 1}}`, even onto
    /// the plan it held: a defer is a statement of the plan, and two concurrent
    /// ones both count (#334).
    pub(super) fn op_in(
        &self,
        engine: &Engine,
        tx: &rusqlite::Transaction<'_>,
    ) -> Result<Option<(InnerOp, [u8; 16])>, EngineError> {
        let (op, stream) = self.op();
        if !self.defers {
            return Ok(Some((op, stream)));
        }
        Ok(super::write::as_patch(engine, tx, &op, &["scheduled_at"])?.map(|p| (p, stream)))
    }

    /// What the command returns, once the op is logged as `done`.
    pub(super) fn result(self, done: Appended) -> CommandResult {
        CommandResult::new(self.task.id, Some(self.task.state), done.op_id, done.seq)
            .with_soft_violations(self.soft)
            .with_ordering_warnings(self.warnings)
    }
}

/// The zone a task's scheduling constraints are evaluated in
/// (`docs/10-cross-cutting/time.md` §5): a routine occurrence planned `zoned`
/// (its routine is pinned) in that zone, everything else in the reader's.
/// A zone this build does not know is the reader's.
fn constraint_zone(task: &Task, reader: &jiff::tz::TimeZone) -> jiff::tz::TimeZone {
    match (&task.planned_at, task.routine_id) {
        (Some(SunriseTime::Zoned { tz, .. }), Some(_)) => {
            jiff::tz::TimeZone::get(tz).unwrap_or_else(|_| reader.clone())
        }
        _ => reader.clone(),
    }
}

/// Whether `task` is open, unarchived and planned where it breaks a `hard`
/// scheduling constraint for a reader in `reader`: what a zone change
/// reports ([`Engine::hard_constraint_violations`]) and what the triage queue
/// flags on every read (`Query::Triage`, #1084). Derived, never stored
/// (`docs/02-domain/scheduling-constraints.md` §Re-evaluation).
pub(super) fn breaks_hard_constraint(task: &Task, reader: &jiff::tz::TimeZone) -> bool {
    !task.archived
        && matches!(
            task.state.effective(),
            TaskState::Todo | TaskState::InProgress
        )
        && !constraint_violations(task, reader).0.is_empty()
}

/// `task`'s violated constraints at its plan, `(hard, soft)`, for a reader in
/// `reader`.
///
/// Constraints are civil windows, so the plan is resolved first (a zone-less
/// one in the reader's zone) and converted to civil time in the evaluation
/// zone ([`constraint_zone`]); no window bound is resolved (time.md §3). A
/// plan this build cannot place on the timeline is checked against nothing:
/// its stand-in instant would invent a violation.
pub(super) fn constraint_violations(
    task: &Task,
    reader: &jiff::tz::TimeZone,
) -> (Vec<ScheduleConstraint>, Vec<ScheduleConstraint>) {
    if task.scheduling_constraints.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let Some(at) = task.planned_at.as_ref().and_then(|s| s.resolve_in(reader)) else {
        return (Vec::new(), Vec::new());
    };
    let zdt = at.to_zoned(constraint_zone(task, reader));
    violations_by_severity(&task.scheduling_constraints, &zdt)
}

// ---- table operations ----

/// The dependency-graph walk shared by [`Query::Actionable`](crate::queries::Query::Actionable) and
/// [`Query::FocusPlan`](crate::queries::Query::FocusPlan). Returns `(task id, open blockers, unblocks)`.
///
/// `open_blockers` counts an *unknown* blocker (LEFT JOIN miss) as open: the op
/// that creates it may simply not have arrived yet, and treating it as
/// satisfied would flash the task as actionable and then take it away again.
///
/// `actionable_only` pushes the planner's first criterion into SQL, so a vault
/// full of blocked work cannot crowd the scan cap with rows the planner would
/// throw away anyway.
///
/// An edge the cycle rule suppresses ([`resolved_dependencies`]) is counted
/// in neither direction, so a cycle two devices merged leaves one of its
/// tasks actionable.
///
/// `stream` narrows to one stream; the legacy Inbox id narrows to the tasks
/// of no stream (ADR-0046), as [`Query::StreamTasks`](crate::queries::Query::StreamTasks) reads it.
pub(super) fn actionable_scan(
    conn: &rusqlite::Connection,
    stream: Option<EntityRef>,
    limit: u32,
    actionable_only: bool,
) -> Result<Vec<([u8; 16], u32, u32)>, EngineError> {
    let no_stream = stream.is_some_and(|s| sunrise_domain::names_no_stream(&s));
    let stream_blob: Option<Vec<u8>> = stream.filter(|_| !no_stream).map(|s| s.bytes().to_vec());
    let suppressed = suppressed_edge_keys(conn)?;
    let mut stmt = conn.prepare(
        "SELECT id, open_blockers, unblocks FROM (
             SELECT t.id AS id,
                    (SELECT COUNT(*) FROM task_blockers tb
                       LEFT JOIN tasks b ON b.id = tb.blocker_id
                      WHERE tb.task_id = t.id
                        AND instr(?4, '|' || hex(tb.task_id) || hex(tb.blocker_id) || '|') = 0
                        AND (b.id IS NULL
                             OR (b.deleted = 0
                                 AND b.state NOT IN ('done', 'cancelled')))) AS open_blockers,
                    (SELECT COUNT(*) FROM task_blockers tb2
                       JOIN tasks d ON d.id = tb2.task_id
                      WHERE tb2.blocker_id = t.id
                        AND instr(?4, '|' || hex(tb2.task_id) || hex(tb2.blocker_id) || '|') = 0
                        AND d.deleted = 0 AND d.archived = 0
                        AND d.state NOT IN ('done', 'cancelled')) AS unblocks
             FROM tasks t
             WHERE t.deleted = 0 AND t.archived = 0
               -- Open: not finished. Spelled as an exclusion so a state this
               -- build does not know counts as open, as `todo` (ADR-0045 §6).
               AND t.state NOT IN ('done', 'cancelled')
               AND (?1 IS NULL OR t.stream_id = ?1)
               AND (?5 = 0 OR t.stream_id IS NULL)
         )
         WHERE (?3 = 0 OR open_blockers = 0)
         ORDER BY open_blockers ASC, unblocks DESC, id ASC
         LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(
            params![
                stream_blob,
                limit,
                i64::from(actionable_only),
                suppressed,
                i64::from(no_stream)
            ],
            |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .map(|(raw, open, unblocks)| {
            (
                blob16(&raw),
                u32::try_from(open.max(0)).unwrap_or(u32::MAX),
                u32::try_from(unblocks.max(0)).unwrap_or(u32::MAX),
            )
        })
        .collect())
}

/// Widen a stored 16-byte id back into a typed [`EntityRef`].
pub(super) fn ref_of(kind: EntityKind, raw: &[u8]) -> EntityRef {
    EntityRef::new(kind, blob16(raw))
}

/// Encode a scheduling-constraint list to a canonical-CBOR blob for the
/// `scheduling_constraints` column. An empty list stores `NULL`.
pub(super) fn encode_constraints(list: &[ScheduleConstraint]) -> rusqlite::Result<Option<Vec<u8>>> {
    if list.is_empty() {
        return Ok(None);
    }
    let v = list.to_vec();
    let bytes = sunrise_cbor::encode_canonical(&v)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    Ok(Some(bytes))
}

/// Decode the `scheduling_constraints` column blob (NULL == empty list).
pub(super) fn decode_constraints(
    blob: Option<Vec<u8>>,
) -> Result<Vec<ScheduleConstraint>, EngineError> {
    match blob {
        None => Ok(Vec::new()),
        Some(bytes) => {
            sunrise_cbor::decode_canonical(&bytes).map_err(|e| EngineError::Cbor(e.to_string()))
        }
    }
}

/// A task's `blocked_by` set, read back out of the dependency index.
fn read_task_blockers(
    conn: &rusqlite::Connection,
    id: &[u8; 16],
) -> rusqlite::Result<BTreeSet<EntityRef>> {
    let mut stmt =
        conn.prepare("SELECT blocker_id FROM task_blockers WHERE task_id = ? ORDER BY blocker_id")?;
    let rows = stmt.query_map(params![id.to_vec()], |r| r.get::<_, Vec<u8>>(0))?;
    let mut out = BTreeSet::new();
    for raw in rows {
        let raw = raw?;
        let mut a = [0u8; 16];
        let take = raw.len().min(16);
        a[..take].copy_from_slice(&raw[..take]);
        out.insert(EntityRef::new(EntityKind::Task, a));
    }
    Ok(out)
}

/// The whole dependency graph as every read sees it: the `blocked_by` edges
/// of the projection, with the edges the cycle rule suppresses left out
/// ([`resolved_dependencies`]). The local submit-time cycle check reads it.
fn read_dependency_graph(conn: &rusqlite::Connection) -> Result<DependencyGraph, EngineError> {
    Ok(resolved_dependencies(conn)?.0)
}

/// An edge's place in the cycle rule's order: the stamp of its oldest
/// surviving add, or `None` (first) for an edge the merged set holds no add
/// of, which the projection never writes.
pub(super) type EdgeStamp = Option<super::merge::Stamp>;

/// The dependency graph with the cycle rule applied, and the edges it
/// suppresses (#333, ADR-0065 §5).
///
/// `blocked_by` merges as an add-wins set, so edges two devices add
/// concurrently can close a cycle neither device could have written, and
/// every task on it would read as blocked for good. The rule is applied
/// here, at read time, and never written: oldest edge first, by the stamp of
/// the edge's oldest surviving add ([`sunrise_domain::resolve_cycles`]). So
/// one task's write never re-projects another's row, and every replica that
/// holds the same merged sets reads the same graph. An acyclic graph, the
/// usual case, costs one scan and no stamp lookup.
pub(super) fn resolved_dependencies(
    conn: &rusqlite::Connection,
) -> Result<(DependencyGraph, Vec<SuppressedEdge<EdgeStamp>>), EngineError> {
    let mut stmt = conn.prepare("SELECT task_id, blocker_id FROM task_blockers")?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
    })?;
    let mut edges = Vec::new();
    for row in rows {
        let (task, blocker) = row?;
        edges.push((task_ref(&task), task_ref(&blocker)));
    }
    let graph = DependencyGraph::from_edges(edges.iter().copied());
    if !graph.has_cycle() {
        return Ok((graph, Vec::new()));
    }
    let adds = super::merge::oldest_live_adds(conn, "blocked_by")?;
    let stamped = edges.into_iter().map(|(task, blocker)| {
        let element = ciborium::value::Value::serialized(&blocker)
            .ok()
            .and_then(|v| super::merge::encode_value(&v).ok());
        let at = element.and_then(|e| adds.get(&(*task.bytes(), e)).copied());
        (task, blocker, at)
    });
    Ok(resolve_cycles(stamped))
}

/// The edges [`resolved_dependencies`] suppresses, as the SQL readers of
/// `task_blockers` leave them out: `|` then each edge's
/// `hex(task_id) || hex(blocker_id)` followed by `|`, or empty when there
/// are none. A reader adds
/// `instr(?, '|' || hex(tb.task_id) || hex(tb.blocker_id) || '|') = 0`.
pub(super) fn suppressed_edge_keys(conn: &rusqlite::Connection) -> Result<String, EngineError> {
    use std::fmt::Write as _;
    let (_, suppressed) = resolved_dependencies(conn)?;
    if suppressed.is_empty() {
        return Ok(String::new());
    }
    let mut out = String::from("|");
    for edge in suppressed {
        for b in edge.task.bytes().iter().chain(edge.blocker.bytes()) {
            let _ = write!(out, "{b:02X}");
        }
        out.push('|');
    }
    Ok(out)
}

/// Widen a stored 16-byte id back into a Task [`EntityRef`].
fn task_ref(raw: &[u8]) -> EntityRef {
    let mut a = [0u8; 16];
    let take = raw.len().min(16);
    a[..take].copy_from_slice(&raw[..take]);
    EntityRef::new(EntityKind::Task, a)
}

#[allow(
    clippy::too_many_lines,
    reason = "one statement and a line per column of the row; the length is the column count"
)]
pub(super) fn read_task(
    conn: &rusqlite::Connection,
    id: &[u8; 16],
) -> Result<Option<Task>, EngineError> {
    let id_blob: Vec<u8> = id.to_vec();
    let row = conn
        .query_row(
            "SELECT stream_id, title, state, priority, energy, estimated_min,
                    planned_at_ms, hard_due_at_ms, completed_at_ms, deferred_count,
                    archived, deleted, body, scheduling_constraints,
                    routine_id, routine_occurrence, created_at_ms, updated_at_ms,
                    planned_at_kind, planned_at_tz,
                    hard_due_at_kind, hard_due_at_tz,
                    completed_at_kind, completed_at_tz, extra, reminder_lead_s,
                    planned_at_civil, hard_due_at_civil, completed_at_civil, sort_order,
                    triaged_at_ms, target_at_ms, target_at_kind, target_at_tz, target_at_civil,
                    cancel_reason, late_acknowledged_at_ms,
                    hard_constraint_violated
             FROM tasks WHERE id = ?",
            params![id_blob],
            |r| {
                Ok((
                    r.get::<_, Option<Vec<u8>>>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<i64>>(5)?,
                    r.get::<_, Option<i64>>(6)?,
                    r.get::<_, Option<i64>>(7)?,
                    r.get::<_, Option<i64>>(8)?,
                    r.get::<_, i64>(9)?,
                    r.get::<_, i64>(10)?,
                    r.get::<_, i64>(11)?,
                    r.get::<_, Option<Vec<u8>>>(12)?,
                    r.get::<_, Option<Vec<u8>>>(13)?,
                    r.get::<_, Option<Vec<u8>>>(14)?,
                    r.get::<_, Option<i64>>(15)?,
                    r.get::<_, i64>(16)?,
                    r.get::<_, i64>(17)?,
                    r.get::<_, Option<String>>(18)?,
                    r.get::<_, Option<String>>(19)?,
                    r.get::<_, Option<String>>(20)?,
                    r.get::<_, Option<String>>(21)?,
                    r.get::<_, Option<String>>(22)?,
                    r.get::<_, Option<String>>(23)?,
                    r.get::<_, Option<Vec<u8>>>(24)?,
                    r.get::<_, Option<u32>>(25)?,
                    r.get::<_, Option<String>>(26)?,
                    r.get::<_, Option<String>>(27)?,
                    r.get::<_, Option<String>>(28)?,
                    r.get::<_, Option<String>>(29)?,
                    r.get::<_, Option<i64>>(30)?,
                    (
                        r.get::<_, Option<i64>>(31)?,
                        r.get::<_, Option<String>>(32)?,
                        r.get::<_, Option<String>>(33)?,
                        r.get::<_, Option<String>>(34)?,
                        r.get::<_, i64>(37)?,
                    ),
                    (
                        r.get::<_, Option<String>>(35)?,
                        r.get::<_, Option<i64>>(36)?,
                    ),
                ))
            },
        )
        .optional()?;
    let Some(t) = row else {
        return Ok(None);
    };
    let mut contexts = BTreeSet::new();
    {
        let mut stmt = conn.prepare("SELECT context_id FROM task_contexts WHERE task_id = ?")?;
        let rows = stmt.query_map(params![id_blob.clone()], |row| row.get::<_, Vec<u8>>(0))?;
        for r in rows {
            let raw = r?;
            let mut a = [0u8; 16];
            let take = raw.len().min(16);
            a[..take].copy_from_slice(&raw[..take]);
            contexts.insert(EntityRef::new(EntityKind::Context, a));
        }
    }
    let task = Task {
        reminder_lead_s: t.25,
        id: EntityRef::new(EntityKind::Task, *id),
        created_at: ms_to_ts(t.16.max(0)),
        updated_at: ms_to_ts(t.17.max(0)),
        title: t.1,
        body: t.12.map(NoteBody),
        stream_id: t.0.map(|b| EntityRef::new(EntityKind::Stream, blob16(&b))),
        contexts,
        state: parse_task_state(&t.2),
        priority: t.3.and_then(|v| u8::try_from(v).ok()),
        energy: t.4.as_deref().map(parse_energy),
        estimated_duration_s: t.5.and_then(|m| {
            let secs = m.checked_mul(60)?;
            u64::try_from(secs).ok()
        }),
        planned_at: time_from_parts(t.6, t.18.as_deref(), t.19.as_deref(), t.26.as_deref()),
        target_at: time_from_parts(
            t.31 .0,
            t.31 .1.as_deref(),
            t.31 .2.as_deref(),
            t.31 .3.as_deref(),
        ),
        hard_due_at: time_from_parts(t.7, t.20.as_deref(), t.21.as_deref(), t.27.as_deref()),
        scheduling_constraints: decode_constraints(t.13)?,
        completed_at: time_from_parts(t.8, t.22.as_deref(), t.23.as_deref(), t.28.as_deref()),
        deferred_count: t.9,
        // Derived from `block_tasks`, never stored on the task row: the Block
        // op is the only writer of the binding, so the symmetry
        // `docs/02-domain/time-blocks.md` asks for holds by construction and
        // cannot be lost to an entity-level LWW contest over the Task.
        blocks: read_task_blocks(conn, id)?,
        // Restored from the dependency index (migration 0008). Before it
        // existed, `blocked_by` survived only inside the op-log inner op and
        // the materialized projection always read back empty, so nothing could
        // derive `blocked` from it.
        blocked_by: read_task_blockers(conn, id)?,
        assignee: None,
        routine_id: t.14.map(|b| {
            let mut a = [0u8; 16];
            let take = b.len().min(16);
            a[..take].copy_from_slice(&b[..take]);
            EntityRef::new(EntityKind::Routine, a)
        }),
        routine_occurrence: t.15.map(|m| ms_to_ts(m.max(0))),
        hard_constraint_violated: t.31 .4 != 0,
        sort_order: t.29,
        triaged_at: t.30.map(ms_to_ts),
        cancel_reason: t.32 .0,
        late_acknowledged_at: t.32 .1.map(ms_to_ts),
        archived: t.10 != 0,
        deleted: t.11 != 0,
        unknown: decode_unknowns(t.24),
    };
    Ok(Some(task))
}
