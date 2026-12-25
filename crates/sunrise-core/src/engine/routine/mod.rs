//! The Routine command path, materialization, and reads of the `routines` table.
//!
//! Routine ops route to the vault-meta log: a Routine is not owned by any one
//! Stream, and its occurrences are minted locally from the rule rather than
//! travelling as task ops.
//!
//! `streak_advance` lives here although the Task command path calls it. Its
//! whole body is routine bookkeeping — it is the only consumer of
//! `StreakStateProj` — so leaving it beside `complete_task` would drag
//! `routines`, `streak_state` and `materialized_until` into that module for one
//! function.
//!
//! Materialization writes no row either: each occurrence it generates is a
//! `task.create` appended and folded like any command's
//! (`Engine::append_and_fold`), and an occurrence this replica already holds
//! is skipped, which is what keeps a regenerated one from being an error.
//!
//! # Routine times (#506, ADR-0066)
//!
//! A routine's anchor is a wall-clock time: `floating` by default, `zoned`
//! when pinned. Its occurrences are expanded in civil space and placed on
//! the timeline in the anchor's zone or the reader's
//! (`docs/10-cross-cutting/time.md` §6), and each one is planned with the
//! anchor's kind. A routine op is written in the form a build before
//! `DOC_SCHEMA_V` 15 reads ([`Routine::legacy_wire_form`]) unless the vault
//! requires `routine.civil_times` ([`Engine::routine_op_form`]).

mod catchup;
mod generate;
mod occurrences;
mod rows;
mod streak;

pub(super) use generate::{build_routine_task, is_stopped};
pub(super) use occurrences::{
    generated_tombstone, hard_violated, is_untouched, occurrence_key_of_task, template_onto,
    UNEDITED,
};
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
use crate::feature::ROUTINE_SHIFT_POLICY_FEATURE;
use crate::inner_op::InnerOp;
use crate::queries::QueryResult;
use rusqlite::Transaction;
use std::collections::BTreeSet;
use sunrise_domain::{
    split_routine_id, EditScope, Routine, RoutineDraft, RoutinePatch, ShiftedOccurrence, Task,
    TaskPatch, Unknowns,
};
use sunrise_id::{EntityKind, EntityRef};
use sunrise_storage::Db;

/// The feature a routine op uses when it carries a routine time the wire form
/// before `DOC_SCHEMA_V` 15 cannot (#506): a `floating` anchor, an `all_day`
/// end, a `zoned` wall-clock time in a DST gap, a non-instant pause.
pub(crate) const ROUTINE_CIVIL_TIMES_FEATURE: &str = "routine.civil_times";

/// The feature a routine op uses when it carries `split_from`: a routine that
/// continues a split series (#331), whose occurrences are keyed on the series
/// root.
pub(crate) const ROUTINE_SERIES_FEATURE: &str = "routine.series";

impl Engine {
    /// The form of `routine` its op is written in.
    ///
    /// `routine` itself when the vault requires `routine.civil_times`. Else
    /// its [`Routine::legacy_wire_form`] when it has one, which every build
    /// reads as this same routine. Else `routine` itself, after requiring the
    /// feature, which [`Engine::require_features`] refuses while a paired
    /// device has not said it supports it: such a device could not read the
    /// op, and would go on writing the routine in the old form.
    ///
    /// # Errors
    /// [`EngineError::FeatureUnsupportedByDevices`] as above; storage.
    pub(super) fn routine_op_form(
        &self,
        db: &mut Db,
        routine: &Routine,
    ) -> Result<Routine, EngineError> {
        // A policy other than `pause` is on the wire, which only a vault that
        // requires `routine.shift_policy` takes (ADR-0073 §3).
        if !routine.shift_policy.is_default_pause()
            && !self.vault_requires(db.conn(), ROUTINE_SHIFT_POLICY_FEATURE)?
        {
            self.require_features(db, &[ROUTINE_SHIFT_POLICY_FEATURE], false)?;
        }
        if self.vault_requires(db.conn(), ROUTINE_CIVIL_TIMES_FEATURE)? {
            return Ok(routine.clone());
        }
        if let Some(legacy) = routine.legacy_wire_form() {
            return Ok(legacy);
        }
        self.require_features(db, &[ROUTINE_CIVIL_TIMES_FEATURE], false)?;
        Ok(routine.clone())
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
            skip_dates: Vec::new(),
            skipped_keys: Vec::new(),
            catchup_policy: d.catchup_policy,
            streak_counter: 0,
            last_completed_at: None,
            grace_window_s: None,
            forgiveness_enabled: true,
            streak_started_at: None,
            forgivenesses_in_window: 0,
            split_from: None,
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
        let wire = match self.routine_op_form(db, &routine) {
            Ok(wire) => wire,
            // A floating routine in a vault a paired device cannot read one
            // in yet. The routine the user asked for is written, pinned in
            // its zone: the behaviour every device understands, which is
            // what a routine was before #506. One edit unpins it once the
            // devices have updated. An explicit edit to floating is refused
            // instead (`update_routine`), because that is the user asking.
            Err(EngineError::FeatureUnsupportedByDevices { devices, .. }) => {
                tracing::info!(
                    ev = "core.routine.pinned_for_older_devices",
                    n_devices = devices.len() as u64,
                    "a new routine was pinned to its zone rather than following the \
                     traveller, because a paired device does not support \
                     routine.civil_times yet"
                );
                routine.rezone_pinned();
                self.routine_op_form(db, &routine)?
            }
            Err(e) => return Err(e),
        };
        // Routine ops route to the vault-meta log.
        let op = InnerOp::RoutineCreate(Box::new(wire));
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
        scope: EditScope,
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
            EditScope::All => self.edit_series(db, id, patch),
            EditScope::This { key } => self.edit_occurrence(db, id, &key, patch),
            EditScope::ThisAndFuture { key } => self.split_series(db, id, &key, patch),
        }
    }

    /// An edit of the whole series ([`EditScope::All`]): the routine itself.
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
        let effect = patch.apply_to(&mut routine, ms_to_ts(now_ms.cast_signed()))?;

        let wire = self.routine_op_form(db, &routine)?;
        let op = InnerOp::RoutineUpdate(Box::new(wire));
        let now = routine.updated_at;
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
                self.untouched_future(db.conn(), id, now)?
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
                members.extend(self.generated_update(tx, t)?);
            }
            let done = self.append_and_fold_group(tx, members, now_ms)?;
            Ok(done.first().copied().unwrap_or(Appended::NOTHING))
        })?;
        let (op_id, seq) = (done.op_id, done.seq);

        if is_stopped(&was) && !is_stopped(&routine) {
            self.resume_routine(db, id)?;
        } else {
            self.materialize_one_routine(db, &routine, now_ms)?;
        }

        Ok(CommandResult::new(id, None, op_id, seq))
    }

    /// An edit of one occurrence ([`EditScope::This`]): written onto that
    /// occurrence's task only, as the user's edit of it, so it is touched
    /// from then on and no later propagation reaches it. An occurrence not
    /// generated yet is generated first. A time in `patch.starts_at` moves
    /// the task's plan; the occurrence keeps its key.
    fn edit_occurrence(
        &self,
        db: &mut Db,
        id: EntityRef,
        key: &str,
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
        if !routine.has_occurrence(key) {
            return Err(EngineError::NotFound(format!(
                "occurrence {key} of routine {id}"
            )));
        }
        let task_id = routine.occurrence_task_id(key);
        let exists = read_task(db.conn(), task_id.bytes())?.is_some_and(|t| !t.deleted);
        if !exists {
            let civil = routine
                .occurrence_civil(key)
                .ok_or_else(|| EngineError::Invalid(format!("occurrence key {key}")))?;
            let reader = self.device_zone();
            let at = routine
                .occurrence_instant(civil, &reader)
                .ok_or_else(|| EngineError::Invalid(format!("occurrence {key} has no time")))?;
            let occ = ShiftedOccurrence {
                planned_at: routine.occurrence_time(civil),
                occurrence: sunrise_domain::Occurrence {
                    key: key.to_owned(),
                    civil,
                    at,
                },
                reanchored: false,
            };
            let task = build_routine_task(&routine, &occ, None, now_ms, &reader);
            db.with_tx(|tx| self.generate(tx, task, now_ms))?;
        }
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
        }
        if let Some(at) = patch.starts_at {
            edit.planned_at = Some(Some(at));
        }
        if let Some(list) = patch.scheduling_constraints {
            edit.scheduling_constraints = Some(list);
        }
        self.update_task(db, task_id, edit)
    }

    /// An edit of the occurrence at `key` and every one after it
    /// ([`EditScope::ThisAndFuture`]): the series is split there
    /// ([`Routine::split_at`]). The routine ends before `key`, a new routine
    /// continues the series from it with the edit applied, and of the
    /// routine's occurrences at or after `key`, each untouched open one the
    /// continuation has is adopted (it takes the continuation's id and
    /// template) and each it does not is tombstoned; a touched one is left as
    /// it is. All of it is one group (ADR-0065 §6), so no replica shows the
    /// split half made. The result names the continuation.
    ///
    /// The continuation names the series root in `split_from`, which only a
    /// build with the feature `routine.series` reads, so the split is
    /// refused while a paired device lacks it.
    fn split_series(
        &self,
        db: &mut Db,
        id: EntityRef,
        key: &str,
        patch: RoutinePatch,
    ) -> Result<CommandResult, EngineError> {
        let now_ms = self.clock.now_ms();
        let now = ms_to_ts(now_ms.cast_signed());
        let routine = read_routine(db.conn(), id.bytes())?
            .ok_or_else(|| EngineError::NotFound(format!("routine {id}")))?;
        // Splitting again where the series was already split edits the
        // routine that continues it.
        let continues = split_routine_id(&routine.series_root(), key);
        if read_routine(db.conn(), continues.bytes())?.is_some_and(|r| !r.deleted) {
            return self.edit_series(db, continues, patch);
        }
        let split = routine
            .split_at(key, now)
            .map_err(|e| EngineError::Invalid(format!("split routine {id}: {e}")))?;
        let mut next = split.continuation;
        patch.apply_to(&mut next, now)?;
        self.require_features(db, &[ROUTINE_SERIES_FEATURE], false)?;
        let ended = self.routine_op_form(db, &split.ended)?;
        let created = self.routine_op_form(db, &next)?;

        let reader = self.device_zone();
        let mut adopted = Vec::new();
        let mut dropped = Vec::new();
        for t in Self::open_occurrences(db.conn(), id, UNEDITED)? {
            match occurrence_key_of_task(&routine, &t) {
                Some(k) if k.as_str() >= key && next.has_occurrence(&k) => {
                    let mut t = template_onto(t, &next, &reader);
                    t.routine_id = Some(next.id);
                    if let Some(civil) = next.occurrence_civil(&k) {
                        t.planned_at = Some(next.occurrence_time(civil));
                        t.hard_constraint_violated = hard_violated(&t, &reader);
                    }
                    t.updated_at = now;
                    adopted.push(t);
                }
                None => {}
                Some(k) if k.as_str() < key => {}
                Some(_) => {
                    let mut t = t;
                    t.deleted = true;
                    t.updated_at = now;
                    dropped.push(t);
                }
            }
        }
        let done = db.with_tx(|tx| -> rusqlite::Result<Vec<Appended>> {
            let mut members = vec![
                (InnerOp::RoutineUpdate(Box::new(ended.clone())), META_STREAM),
                (
                    InnerOp::RoutineCreate(Box::new(created.clone())),
                    META_STREAM,
                ),
            ];
            for t in &dropped {
                members.extend(generated_tombstone(tx, t)?);
            }
            for t in &adopted {
                members.extend(self.generated_update(tx, t)?);
            }
            self.append_and_fold_group(tx, members, now_ms)
        })?;
        let created_op = done.get(1).copied().unwrap_or(Appended::NOTHING);
        tracing::info!(
            ev = "core.routine.split",
            n_retained = adopted.len() as u64,
            n_dropped = dropped.len() as u64,
            "a routine edit this-and-future split the series"
        );
        self.materialize_one_routine(db, &next, now_ms)?;
        Ok(CommandResult::new(
            next.id,
            None,
            created_op.op_id,
            created_op.seq,
        ))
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
        let op = InnerOp::RoutineDelete(Box::new(self.routine_op_form(db, &routine)?));
        let dropped = self.untouched_future(db.conn(), id, routine.updated_at)?;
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

    pub(super) fn skip_routine_occurrence(
        &self,
        db: &mut Db,
        id: EntityRef,
        occurrence_key: &str,
    ) -> Result<CommandResult, EngineError> {
        require_kind(id, EntityKind::Routine)?;
        let now_ms = self.clock.now_ms();
        let mut routine = read_routine(db.conn(), id.bytes())?
            .ok_or_else(|| EngineError::NotFound(format!("routine {id}")))?;
        if !routine.skipped_keys.iter().any(|k| k == occurrence_key) {
            routine.skipped_keys.push(occurrence_key.to_owned());
        }
        routine.updated_at = ms_to_ts(now_ms.cast_signed());

        // The occurrence's task goes with it only when it is untouched: one a
        // user edited, or that something refers to, is kept.
        let task_id = routine.occurrence_task_id(occurrence_key);
        let dropped: Vec<Task> = if is_untouched(db.conn(), task_id)? {
            read_task(db.conn(), task_id.bytes())?.into_iter().collect()
        } else {
            Vec::new()
        };
        let op = InnerOp::RoutineUpdate(Box::new(self.routine_op_form(db, &routine)?));
        let done = db.with_tx(|tx| self.write_and_take_back(tx, op, &dropped, now_ms))?;
        Ok(CommandResult::new(id, None, done.op_id, done.seq))
    }

    pub(super) fn query_routines(&self, db: &Db) -> Result<QueryResult, EngineError> {
        let now_ms = self.clock.now_ms();
        let shifts = super::shift::keyed_shifts(db.conn())?;
        Ok(QueryResult::Routines(
            read_routines(db.conn())?
                .into_iter()
                .map(|r| self.streak_now(r, &shifts, now_ms))
                .collect(),
        ))
    }
}
