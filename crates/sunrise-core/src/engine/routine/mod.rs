//! The Routine command path, generation, and reads of the `routines` table.
//!
//! Routine ops route to the vault-meta log: a Routine is not owned by any one
//! Stream, and its occurrences are made locally from the rule rather than
//! travelling as task ops.
//!
//! Generation writes no row itself: each occurrence it makes is a
//! `task.create` appended and folded like any command's
//! (`Engine::append_and_fold`), marked as the engine's own, and an occurrence
//! this replica already holds is skipped, which is what keeps one made twice
//! from being an error.
//!
//! - `generate` makes the occurrences ahead, and the missed ones the catch-up
//!   policy asks for;
//! - `completion` makes the next occurrence of a routine that repeats after it
//!   was last done (ADR-0082);
//! - `occurrences` says which occurrence the engine may still rewrite or take
//!   back, and does;
//! - `view` is what a view shows of a routine and its occurrences;
//! - `streak` is what a completion writes;
//! - `rows` is how a routine is stored.
//!
//! # Routine times (#506, ADR-0066)
//!
//! A routine's anchor is a wall-clock time: `floating` by default, `zoned`
//! when pinned. Its occurrences are expanded in civil space and placed on
//! the timeline in the anchor's zone or the reader's
//! (`docs/10-cross-cutting/time.md` §6), and each one is planned with the
//! anchor's kind.

mod completion;
mod generate;
mod occurrences;
mod rows;
mod streak;
mod view;

pub(super) use occurrences::occurrence_key_of_task;
pub(super) use rows::{
    catchup_policy_str, decode_blob_opt, encode_blob_opt, encode_rrule, encode_streak_state,
    read_routine, read_routines,
};
pub(super) use streak::StreakWrite;

use super::ids::{home_of, ms_to_ts, require_kind};
use super::task::read_task;
use super::write::Appended;
use super::{Engine, EngineError, META_STREAM};
use crate::commands::CommandResult;
use crate::feature::{
    ROUTINE_AFTER_COMPLETION_FEATURE, ROUTINE_DEADLINES_FEATURE, ROUTINE_SHIFT_POLICY_FEATURE,
};
use crate::inner_op::InnerOp;
use rusqlite::Transaction;
use std::collections::BTreeSet;
use sunrise_domain::{
    Occurrence, OccurrenceKey, Routine, RoutineDraft, RoutinePatch, RoutineScope,
    ShiftedOccurrence, SunriseTime, Task, TaskPatch, TaskState, Unknowns,
};
use sunrise_id::{EntityKind, EntityRef};
use sunrise_storage::Db;

use generate::{build_routine_task, is_stopped};
use occurrences::{generated_tombstone, is_untouched, planned_civil, presence, Presence};

/// The feature a routine op uses when it carries a routine time that is no
/// instant (#506): a `floating` or `zoned` anchor, an `all_day` end.
pub(crate) const ROUTINE_CIVIL_TIMES_FEATURE: &str = "routine.civil_times";

impl Engine {
    /// Make the vault require every feature a write of `routine` uses
    /// (ADR-0045 §7).
    ///
    /// Civil times are required outright: every build that can still merge
    /// with this one reads them. The rest are refused while a paired device
    /// has not said it supports them, naming it, because such a device would
    /// generate from a routine it reads only part of.
    ///
    /// # Errors
    /// [`EngineError::FeatureUnsupportedByDevices`] as above; storage.
    pub(super) fn require_routine_features(
        &self,
        db: &mut Db,
        routine: &Routine,
    ) -> Result<(), EngineError> {
        let template = &routine.template;
        let asked: Vec<&str> = [
            (
                !routine.shift_policy.is_default_pause(),
                ROUTINE_SHIFT_POLICY_FEATURE,
            ),
            (
                template.target_offset.is_some() || template.hard_due_offset.is_some(),
                ROUTINE_DEADLINES_FEATURE,
            ),
            (
                routine.rrule.unit.is_some(),
                ROUTINE_AFTER_COMPLETION_FEATURE,
            ),
        ]
        .into_iter()
        .filter_map(|(used, id)| used.then_some(id))
        .collect();
        self.require_features(db, &asked, false)?;
        self.require_features(db, &[ROUTINE_CIVIL_TIMES_FEATURE], true)?;
        Ok(())
    }

    pub(super) fn create_routine(
        &self,
        db: &mut Db,
        mut d: RoutineDraft,
    ) -> Result<CommandResult, EngineError> {
        d.validate()?;
        d.template.stream_id = home_of(d.template.stream_id)?;
        // The routine op commits before its occurrences are materialized in
        // a second transaction, so a task lock is checked here, up front.
        self.ensure_unlocked(db.conn(), &[EntityKind::Routine, EntityKind::Task])?;
        let now_ms = self.clock.now_ms();
        let routine_id = self.fresh_id(EntityKind::Routine, now_ms);
        let mut routine = Routine {
            id: routine_id,
            created_at: ms_to_ts(now_ms.cast_signed()),
            updated_at: ms_to_ts(now_ms.cast_signed()),
            template: d.template,
            rrule: d.rrule,
            timezone: d.timezone,
            starts_at: d.starts_at,
            ends_at: d.ends_at,
            scheduling_constraints: d.scheduling_constraints,
            skipped_keys: Vec::new(),
            catchup_policy: d.catchup_policy,
            grace_window_s: None,
            forgiveness_enabled: true,
            shift_policy: sunrise_domain::ShiftPolicy::Pause,
            streak_keys: Vec::new(),
            paused: false,
            paused_until: None,
            archived: false,
            deleted: false,
            unknown: Unknowns::new(),
        };
        // An instant anchor, end or `UNTIL` in the draft means what a legacy
        // one does: zoned in the draft's zone.
        routine.normalize_legacy_times();
        self.require_routine_features(db, &routine)?;
        // Routine ops route to the vault-meta log.
        let op = InnerOp::RoutineCreate(Box::new(routine.clone()));
        let done = db.with_tx(|tx| self.append_and_fold(tx, &op, &META_STREAM, now_ms))?;
        let (op_id, seq) = (done.op_id, done.seq);

        // Materialize the near-horizon occurrences for the freshly-created
        // routine (first run: `materialized_until` is 0, so the window opens at
        // `starts_at` and any missed occurrences run the catchup policy).
        self.materialize_one_routine(db, &routine, now_ms)?;

        Ok(CommandResult::new(routine_id, None, op_id, seq))
    }

    pub(super) fn update_routine(
        &self,
        db: &mut Db,
        id: EntityRef,
        scope: RoutineScope,
        mut patch: RoutinePatch,
    ) -> Result<CommandResult, EngineError> {
        require_kind(id, EntityKind::Routine)?;
        if let Some(t) = patch.template.as_mut() {
            t.stream_id = home_of(t.stream_id)?;
        }
        patch.validate()?;
        // As in `create_routine`: tasks are regenerated and materialized
        // after the routine op commits.
        self.ensure_unlocked(db.conn(), &[EntityKind::Routine, EntityKind::Task])?;
        match scope {
            RoutineScope::All => self.edit_series(db, id, patch),
            RoutineScope::This { key } => self.edit_occurrence(db, id, &key, patch),
        }
    }

    /// An edit of the whole series ([`RoutineScope::All`]): the routine itself.
    ///
    /// A re-key (the rule, the anchor or the end changed) tombstones the
    /// untouched future occurrences the new rule no longer has, and a
    /// template or constraint change propagates to every untouched open
    /// occurrence, past ones included (§Template propagation). Both are
    /// written in the routine op's transaction: in a field-ops vault one
    /// group, so no replica shows the new routine beside its old occurrences
    /// (ADR-0065 §6).
    fn edit_series(
        &self,
        db: &mut Db,
        id: EntityRef,
        patch: RoutinePatch,
    ) -> Result<CommandResult, EngineError> {
        let now_ms = self.clock.now_ms();
        let mut routine = read_routine(db.conn(), id.bytes())?
            .ok_or_else(|| EngineError::NotFound(format!("routine {id}")))?;
        let was = routine.clone();
        let now = ms_to_ts(now_ms.cast_signed());
        let effect = patch.apply_to(&mut routine, now)?;
        if effect.new_series && routine.repeats_after_completion() {
            // A series that begins with this edit begins no earlier (ADR-0082).
            self.anchor_no_earlier_than_today(&mut routine, now);
        }

        self.require_routine_features(db, &routine)?;
        let op = InnerOp::RoutineUpdate(Box::new(routine.clone()));
        let mut work = self.rework_occurrences(
            db.conn(),
            &was,
            &routine,
            effect.structural,
            effect.template,
            now,
        )?;
        let stops = is_stopped(&routine) && !is_stopped(&was);
        if routine.archived && stops {
            let held: BTreeSet<EntityRef> = work.dropped.iter().map(|t| t.id).collect();
            work.dropped.extend(
                self.untouched_ahead(db.conn(), &routine, now)?
                    .into_iter()
                    .filter(|t| !held.contains(&t.id)),
            );
            let gone: BTreeSet<EntityRef> = work.dropped.iter().map(|t| t.id).collect();
            work.rewritten.retain(|t| !gone.contains(&t.id));
        }
        let done = db.with_tx(|tx| -> rusqlite::Result<Appended> {
            let mut members = vec![(op.clone(), META_STREAM)];
            for t in &work.dropped {
                members.extend(generated_tombstone(tx, t)?);
            }
            for t in &work.rewritten {
                members.extend(Self::generated_update(tx, t)?);
            }
            let done = self.append_and_fold_group(tx, members, now_ms)?;
            Ok(done.first().copied().unwrap_or(Appended::NOTHING))
        })?;
        let (op_id, seq) = (done.op_id, done.seq);

        if effect.new_series || (is_stopped(&was) && !is_stopped(&routine)) {
            self.resume_routine(db, id)?;
        } else {
            self.materialize_one_routine(db, &routine, now_ms)?;
        }

        Ok(CommandResult::new(id, None, op_id, seq))
    }

    /// Move `routine`'s anchor up to today, at its time of day, when it is
    /// before it.
    fn anchor_no_earlier_than_today(&self, routine: &mut Routine, now: jiff::Timestamp) {
        let reader = self.device_zone();
        let today = now.to_zoned(routine.occurrence_zone(&reader)).date();
        if let Some(anchor) = routine.anchor_civil().filter(|c| c.date() < today) {
            let civil = today.to_datetime(anchor.time());
            routine.starts_at = match &routine.starts_at {
                SunriseTime::Floating { .. } => SunriseTime::floating(civil),
                _ => routine.occurrence_time(civil),
            };
        }
    }

    /// An edit of one occurrence ([`RoutineScope::This`]): written onto that
    /// occurrence's task only, as the user's edit of it, so it is touched
    /// from then on and no later propagation reaches it. An occurrence not
    /// generated yet is generated first. A time in `patch.starts_at` moves
    /// the task's plan; the occurrence keeps its key.
    fn edit_occurrence(
        &self,
        db: &mut Db,
        id: EntityRef,
        key: &OccurrenceKey,
        patch: RoutinePatch,
    ) -> Result<CommandResult, EngineError> {
        if !patch.is_occurrence_edit() {
            return Err(EngineError::Invalid(
                "an edit of one occurrence sets only the template, the time and the \
                 constraints"
                    .into(),
            ));
        }
        let now_ms = self.clock.now_ms();
        let routine = read_routine(db.conn(), id.bytes())?
            .ok_or_else(|| EngineError::NotFound(format!("routine {id}")))?;
        if routine.is_skipped(key) {
            return Err(no_occurrence(id, key));
        }
        let task_id = self.occurrence_of(db, &routine, key, now_ms)?;
        let mut edit = TaskPatch::default();
        if let Some(t) = patch.template {
            let was = &routine.template;
            if t.title != was.title {
                edit.title = Some(t.title);
            }
            if t.body != was.body {
                edit.body = Some(t.body);
            }
            if t.stream_id != was.stream_id {
                edit.stream_id = Some(t.stream_id);
            }
            if t.contexts != was.contexts {
                edit.contexts = Some(t.contexts);
            }
            if t.priority != was.priority {
                edit.priority = Some(t.priority);
            }
            if t.energy != was.energy {
                edit.energy = Some(t.energy);
            }
            if t.estimated_duration_s != was.estimated_duration_s {
                edit.estimated_duration_s = Some(t.estimated_duration_s);
            }
            if t.target_offset != was.target_offset || t.hard_due_offset != was.hard_due_offset {
                let mut edited = routine.clone();
                edited.template.target_offset = t.target_offset;
                edited.template.hard_due_offset = t.hard_due_offset;
                edited.template.validate_deadlines(routine.anchor_civil())?;
                let occurrence = read_task(db.conn(), task_id.bytes())?;
                if let Some((civil, planned)) = occurrence
                    .as_ref()
                    .and_then(|o| planned_civil(o).zip(o.planned_at.as_ref()))
                {
                    let (target, due) = edited.deadlines_of(civil, planned);
                    edit.target_at = Some(target);
                    edit.hard_due_at = Some(due);
                }
            }
        }
        if let Some(at) = patch.starts_at {
            edit.planned_at = Some(Some(at));
        }
        if let Some(list) = patch.scheduling_constraints {
            edit.scheduling_constraints = Some(list);
        }
        self.update_task(db, task_id, edit)
    }

    /// The task of `routine`'s occurrence `key`, generated first when it is
    /// not there.
    ///
    /// # Errors
    /// [`EngineError::NotFound`] for a key that names none of the routine's
    /// occurrences, and for one whose task the user deleted.
    fn occurrence_of(
        &self,
        db: &mut Db,
        routine: &Routine,
        key: &OccurrenceKey,
        now_ms: u64,
    ) -> Result<EntityRef, EngineError> {
        let task_id = routine.occurrence_task_id(key);
        if !routine.repeats_after_completion() {
            if !routine.produces(key) {
                return Err(no_occurrence(routine.id, key));
            }
            if presence(db.conn(), task_id.bytes())? != Presence::Held {
                let reader = self.device_zone();
                let civil = routine
                    .occurrence_civil(key)
                    .ok_or_else(|| no_occurrence(routine.id, key))?;
                let at = routine
                    .occurrence_instant(civil, &reader)
                    .ok_or_else(|| no_occurrence(routine.id, key))?;
                let occ = ShiftedOccurrence {
                    planned_at: routine.occurrence_time(civil),
                    occurrence: Occurrence {
                        key: key.clone(),
                        civil,
                        at,
                    },
                    reanchored: false,
                };
                let task = build_routine_task(routine, &occ, None, now_ms, &reader);
                db.with_tx(|tx| self.generate(tx, task, now_ms))?;
            }
        }
        let held = presence(db.conn(), task_id.bytes())? == Presence::Held
            && read_task(db.conn(), task_id.bytes())?
                .is_some_and(|t| !t.deleted && t.routine_id == Some(routine.id));
        if held {
            Ok(task_id)
        } else {
            Err(no_occurrence(routine.id, key))
        }
    }

    pub(super) fn delete_routine(
        &self,
        db: &mut Db,
        id: EntityRef,
    ) -> Result<CommandResult, EngineError> {
        require_kind(id, EntityKind::Routine)?;
        let now_ms = self.clock.now_ms();
        let mut routine = read_routine(db.conn(), id.bytes())?
            .ok_or_else(|| EngineError::NotFound(format!("routine {id}")))?;
        routine.deleted = true;
        routine.updated_at = ms_to_ts(now_ms.cast_signed());
        self.require_routine_features(db, &routine)?;
        let dropped = self.untouched_ahead(db.conn(), &routine, routine.updated_at)?;
        let op = InnerOp::RoutineDelete(Box::new(routine));
        let done = db.with_tx(|tx| self.write_and_take_back(tx, op, &dropped, now_ms))?;
        Ok(CommandResult::new(id, None, done.op_id, done.seq))
    }

    /// Append the routine op `op` and take back `dropped` in one group.
    fn write_and_take_back(
        &self,
        tx: &Transaction<'_>,
        op: InnerOp,
        dropped: &[Task],
        now_ms: u64,
    ) -> rusqlite::Result<Appended> {
        let mut members = vec![(op, META_STREAM)];
        for t in dropped {
            members.extend(generated_tombstone(tx, t)?);
        }
        let done = self.append_and_fold_group(tx, members, now_ms)?;
        Ok(done.first().copied().unwrap_or(Appended::NOTHING))
    }

    /// Skip occurrence `key`: the routine passes over it, without breaking its
    /// streak.
    ///
    /// Of a calendar routine, its task goes with it only when it is untouched:
    /// one a user edited, or that something refers to, is kept. Of one that
    /// repeats after completion, a skip resolves the open occurrence, which is
    /// dropped as the user would drop it, and the next one follows (ADR-0082
    /// §8). Skipping one already skipped changes nothing.
    ///
    /// # Errors
    /// [`EngineError::NotFound`] for a key that names none of the routine's
    /// occurrences, or, of a routine that repeats after completion, not its
    /// open one.
    pub(super) fn skip_routine_occurrence(
        &self,
        db: &mut Db,
        id: EntityRef,
        key: &OccurrenceKey,
    ) -> Result<CommandResult, EngineError> {
        require_kind(id, EntityKind::Routine)?;
        let now_ms = self.clock.now_ms();
        let mut routine = read_routine(db.conn(), id.bytes())?
            .ok_or_else(|| EngineError::NotFound(format!("routine {id}")))?;
        let task_id = routine.occurrence_task_id(key);
        let after_completion = routine.repeats_after_completion();
        let exists = if after_completion {
            Self::places_in(db.conn(), &routine)?
                .into_values()
                .any(|t| t.id == task_id && (t.is_open() || routine.is_skipped(key)))
        } else {
            routine.produces(key)
        };
        if !exists {
            return Err(no_occurrence(id, key));
        }
        if routine.is_skipped(key) {
            return Ok(CommandResult::new(id, None, [0u8; 16], 0));
        }
        routine.skipped_keys.push(key.clone());
        routine.updated_at = ms_to_ts(now_ms.cast_signed());
        if after_completion {
            let drop = TaskPatch {
                state: Some(TaskState::Cancelled),
                ..Default::default()
            };
            return self.write_with_occurrence(db, routine, task_id, drop, now_ms);
        }
        let dropped: Vec<Task> = if is_untouched(db.conn(), task_id)? {
            read_task(db.conn(), task_id.bytes())?.into_iter().collect()
        } else {
            Vec::new()
        };
        self.require_routine_features(db, &routine)?;
        let op = InnerOp::RoutineUpdate(Box::new(routine));
        let done = db.with_tx(|tx| self.write_and_take_back(tx, op, &dropped, now_ms))?;
        Ok(CommandResult::new(id, None, done.op_id, done.seq))
    }

    /// Undo a skip of occurrence `key`: the routine has it again, a past one
    /// too, since the user asked for it by name.
    ///
    /// Of a routine that repeats after completion the occurrence is reopened,
    /// which takes the one after it back while that is untouched. An
    /// occurrence whose task the user deleted stays deleted.
    ///
    /// # Errors
    /// [`EngineError::NotFound`] when the user did not skip `key`. A context
    /// shift's skip is not the user's: it goes when the shift ends.
    pub(super) fn unskip_routine_occurrence(
        &self,
        db: &mut Db,
        id: EntityRef,
        key: &OccurrenceKey,
    ) -> Result<CommandResult, EngineError> {
        require_kind(id, EntityKind::Routine)?;
        let now_ms = self.clock.now_ms();
        let mut routine = read_routine(db.conn(), id.bytes())?
            .ok_or_else(|| EngineError::NotFound(format!("routine {id}")))?;
        if !routine.is_skipped(key) {
            return Err(EngineError::NotFound(format!(
                "a skip of occurrence {key} of routine {id}"
            )));
        }
        routine.skipped_keys.retain(|k| k != key);
        routine.updated_at = ms_to_ts(now_ms.cast_signed());
        let task_id = routine.occurrence_task_id(key);
        if routine.repeats_after_completion() {
            let dropped = read_task(db.conn(), task_id.bytes())?
                .is_some_and(|t| !t.deleted && t.state == TaskState::Cancelled);
            if dropped {
                let reopen = TaskPatch {
                    state: Some(TaskState::Todo),
                    ..Default::default()
                };
                return self.write_with_occurrence(db, routine, task_id, reopen, now_ms);
            }
        }
        self.require_routine_features(db, &routine)?;
        let op = InnerOp::RoutineUpdate(Box::new(routine.clone()));
        let done = db.with_tx(|tx| self.append_and_fold(tx, &op, &META_STREAM, now_ms))?;
        self.materialize_one_routine(db, &routine, now_ms)?;
        // Generation makes what is ahead. One already due it would leave to
        // the catch-up policy, but this one was asked for.
        let due = routine
            .occurrence_civil(key)
            .and_then(|c| routine.occurrence_instant(c, &self.device_zone()))
            .is_some_and(|at| at <= routine.updated_at);
        if due && !is_stopped(&routine) && presence(db.conn(), task_id.bytes())? != Presence::Held {
            self.occurrence_of(db, &routine, key, now_ms)?;
        }
        Ok(CommandResult::new(id, None, done.op_id, done.seq))
    }

    /// Write `routine` and the user's `patch` of its occurrence `task` in one
    /// group.
    fn write_with_occurrence(
        &self,
        db: &mut Db,
        routine: Routine,
        task: EntityRef,
        patch: TaskPatch,
        now_ms: u64,
    ) -> Result<CommandResult, EngineError> {
        let write = self.plan_update(db.conn(), task, patch, now_ms)?;
        self.require_routine_features(db, &routine)?;
        let id = routine.id;
        let members = vec![
            (InnerOp::RoutineUpdate(Box::new(routine)), META_STREAM),
            write.op(),
        ];
        let done = db.with_tx(|tx| self.append_and_fold_group(tx, members, now_ms))?;
        let done = done.first().copied().unwrap_or(Appended::NOTHING);
        Ok(CommandResult::new(id, None, done.op_id, done.seq))
    }
}

/// The refusal of a key that names none of `routine`'s occurrences.
fn no_occurrence(routine: EntityRef, key: &OccurrenceKey) -> EngineError {
    EngineError::NotFound(format!("occurrence {key} of routine {routine}"))
}
