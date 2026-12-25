//! Generation: the tasks a routine's rule makes ahead of the clock, and the
//! ones it makes for occurrences missed while no device was looking.
//!
//! The two halves are bounded differently. The future is expanded whole on
//! every run, from now to the rule's horizon, so nothing that changes what a
//! routine generates (its rule, its zone, a shift, a skip taken back) can
//! leave a gap. The past is looked at once: `routines.materialized_until_ms`
//! is the moment generation last ran, and only what came due after it is
//! caught up, under the routine's policy.

use super::super::ids::{domain_bytes, ms_to_ts};
use super::super::{Engine, EngineError};
use super::occurrences::{hard_violated, presence, Presence};
use super::rows::{read_routine, read_routines};
use crate::commands::CommandResult;
use crate::inner_op::InnerOp;
use jiff::tz::TimeZone;
use rusqlite::{params, OptionalExtension, Transaction};
use std::collections::BTreeSet;
use sunrise_domain::{
    catchup_title, materialization_horizon_days, Routine, RoutineCatchupPolicy, ShiftedOccurrence,
    Task, TaskState, Unknowns,
};
use sunrise_id::{EntityKind, EntityRef};
use sunrise_storage::Db;

impl Engine {
    pub(in crate::engine) fn materialize_routines(
        &self,
        db: &mut Db,
        now_ms: u64,
    ) -> Result<CommandResult, EngineError> {
        for routine in read_routines(db.conn())? {
            self.materialize_one_routine(db, &routine, now_ms)?;
        }
        // No single target entity; return a routine-kind sentinel.
        Ok(CommandResult::new(
            EntityRef::new(EntityKind::Routine, [0u8; 16]),
            None,
            [0u8; 16],
            0,
        ))
    }

    /// Generate `routine`'s occurrences this replica does not hold: every one
    /// from now to the rule's horizon, and under the catch-up policy the ones
    /// that came due since generation last ran.
    ///
    /// Occurrences are placed on the timeline for this device's reader zone
    /// (a floating routine's at its wall clock here), under its shift policy
    /// ([`Routine::occurrences_under_shifts`]). One the engine itself took
    /// back is given again when it is still ahead ([`Presence::TakenBack`]);
    /// one a user deleted is not.
    ///
    /// One transaction: the writes and the marker commit together, so a crash
    /// never leaves the marker ahead of the tasks it stands for.
    pub(in crate::engine) fn materialize_one_routine(
        &self,
        db: &mut Db,
        routine: &Routine,
        now_ms: u64,
    ) -> Result<(), EngineError> {
        let marker = read_materialized_until(db.conn(), routine.id.bytes())?;
        if is_stopped(routine) {
            return Ok(());
        }
        if routine.repeats_after_completion() {
            db.with_tx(|tx| -> rusqlite::Result<()> {
                self.fill_completion_gap(tx, routine, None, now_ms)?;
                set_materialized_until(tx, routine.id.bytes(), now_ms)
            })?;
            return Ok(());
        }
        let reader = self.device_zone();
        let horizon_ms = u64::from(materialization_horizon_days(&routine.rrule.freq)) * 86_400_000;
        let starts_ms = routine
            .anchor_civil()
            .and_then(|c| routine.occurrence_instant(c, &reader))
            .map_or(0, |t| u64::try_from(t.as_millisecond().max(0)).unwrap_or(0));
        let from_ms = starts_ms.max(marker.min(now_ms));
        let end_ms = now_ms.saturating_add(horizon_ms);
        let now = ms_to_ts(now_ms.cast_signed());
        let since = ms_to_ts(i64::try_from(marker).unwrap_or(i64::MAX));
        let mut occurrences = Vec::new();
        if from_ms < end_ms {
            let shifts = super::super::shift::keyed_shifts(db.conn())?;
            occurrences = routine
                .occurrences_under_shifts(
                    (
                        ms_to_ts(from_ms.cast_signed()),
                        ms_to_ts(end_ms.cast_signed()),
                    ),
                    &reader,
                    &shifts,
                    &routine.shift_policy,
                )
                .map_err(|e| EngineError::Invalid(format!("routine expand: {e}")))?
                .generate;
        }
        let mut jobs: Vec<(ShiftedOccurrence, Option<String>)> = Vec::new();
        let mut missed = Vec::new();
        for o in occurrences {
            let id = routine.occurrence_task_id(&o.occurrence.key);
            let held = presence(db.conn(), id.bytes())?;
            if o.occurrence.at > now {
                if held != Presence::Held {
                    jobs.push((o, None));
                }
            } else if held == Presence::Absent && (marker == 0 || o.occurrence.at > since) {
                missed.push(o);
            }
        }
        // A hard deadline is missed, not lapsed: each occurrence that had one
        // since the routine was made is generated, late, whatever the policy
        // (§Deadlines).
        if routine.template.hard_due_offset.is_some() {
            let (late, before): (Vec<_>, Vec<_>) = missed
                .into_iter()
                .partition(|o| o.occurrence.at >= routine.created_at);
            jobs.extend(late.into_iter().map(|o| (o, None)));
            missed = before;
        }
        match routine.catchup_policy {
            // An unknown policy reads as `skip`, its fallback: it must not
            // materialize a backlog nobody asked for.
            RoutineCatchupPolicy::Skip | RoutineCatchupPolicy::Unknown(_) => {}
            RoutineCatchupPolicy::Queue => jobs.extend(missed.into_iter().map(|o| (o, None))),
            RoutineCatchupPolicy::Merge => {
                let n = missed.len();
                let title = (n >= 2).then(|| catchup_title(&routine.template.title, n));
                jobs.extend(missed.pop().map(|latest| (latest, title)));
            }
        }
        jobs.sort_by_key(|(o, _)| o.occurrence.at);
        db.with_tx(|tx| -> rusqlite::Result<()> {
            for (occ, title) in jobs {
                let task = build_routine_task(routine, &occ, title, now_ms, &reader);
                self.generate(tx, task, now_ms)?;
            }
            set_materialized_until(tx, routine.id.bytes(), now_ms)
        })?;
        Ok(())
    }

    /// Write the occurrence `task` unless this replica holds it: a create, or
    /// the generated `Patch` that gives back one the engine took back. Each is
    /// its own op, with its own seq and stamp.
    pub(in crate::engine) fn generate(
        &self,
        tx: &Transaction<'_>,
        task: Task,
        now_ms: u64,
    ) -> rusqlite::Result<()> {
        match presence(tx, task.id.bytes())? {
            Presence::Held => {}
            Presence::Absent => {
                let stream = domain_bytes(task.stream_id);
                self.append_and_fold(tx, &InnerOp::TaskCreate(task), &stream, now_ms)?;
            }
            Presence::TakenBack => {
                if let Some((op, stream)) = Self::generated_update(tx, &task)? {
                    self.append_and_fold(tx, &op, &stream, now_ms)?;
                }
            }
        }
        Ok(())
    }

    /// Generate for routine `id` again after it stopped generating (an
    /// archive, a pause or a deletion undone): its future is expanded whole,
    /// and what came due while it was stopped was not missed. The next
    /// occurrence of one that repeats after completion is planned no earlier
    /// than today (ADR-0082 §8).
    pub(in crate::engine) fn resume_routine(
        &self,
        db: &mut Db,
        id: EntityRef,
    ) -> Result<(), EngineError> {
        let now_ms = self.clock.now_ms();
        let Some(routine) = read_routine(db.conn(), id.bytes())? else {
            return Ok(());
        };
        let today = ms_to_ts(now_ms.cast_signed())
            .to_zoned(self.device_zone())
            .date();
        db.with_tx(|tx| -> rusqlite::Result<()> {
            if routine.repeats_after_completion() {
                self.fill_completion_gap(tx, &routine, Some(today), now_ms)?;
            }
            set_materialized_until(tx, id.bytes(), now_ms)
        })?;
        self.materialize_one_routine(db, &routine, now_ms)
    }
}

/// Whether `routine` generates nothing until an edit of it: archived,
/// deleted, or paused with no expiry.
pub(in crate::engine) const fn is_stopped(routine: &Routine) -> bool {
    routine.archived || routine.deleted || (routine.paused && routine.paused_until.is_none())
}

/// Build a materialized routine task for one occurrence. `title` carries the
/// merge suffix when a catch-up collapses two or more missed occurrences.
///
/// The task is planned at the occurrence's civil key, of the anchor's kind
/// or, moved by a `shift_tz` shift, in the shift's zone
/// ([`ShiftedOccurrence::planned_at`]): never an instant (ADR-0066 §1).
/// `routine_occurrence` records when it was due for this device's reader.
pub(in crate::engine) fn build_routine_task(
    routine: &Routine,
    occ: &ShiftedOccurrence,
    title: Option<String>,
    now_ms: u64,
    reader: &TimeZone,
) -> Task {
    let mut draft = routine.template.to_draft(Some(occ.planned_at.clone()));
    (draft.target_at, draft.hard_due_at) =
        routine.deadlines_of(occ.occurrence.civil, &occ.planned_at);
    let now = ms_to_ts(now_ms.cast_signed());
    let mut task = Task {
        reminder_lead_s: draft.reminder_lead_s,
        id: routine.occurrence_task_id(&occ.occurrence.key),
        created_at: now,
        updated_at: now,
        title: title.unwrap_or(draft.title),
        body: draft.body,
        stream_id: routine.template.stream_id,
        contexts: draft.contexts.into_iter().collect(),
        state: TaskState::Todo,
        priority: draft.priority,
        energy: draft.energy,
        estimated_duration_s: draft.estimated_duration_s,
        planned_at: draft.planned_at,
        target_at: draft.target_at,
        hard_due_at: draft.hard_due_at,
        // Routine constraints are copied verbatim onto each occurrence.
        scheduling_constraints: routine.scheduling_constraints.clone(),
        completed_at: None,
        deferred_count: 0,
        blocks: BTreeSet::new(),
        blocked_by: BTreeSet::new(),
        assignee: None,
        routine_id: Some(routine.id),
        routine_occurrence: Some(occ.occurrence.at),
        // Set below, once the task it is evaluated on is whole.
        hard_constraint_violated: false,
        sort_order: None,
        triaged_at: None,
        cancel_reason: None,
        late_acknowledged_at: None,
        archived: false,
        deleted: false,
        unknown: Unknowns::new(),
    };
    // An occurrence that breaks a `hard` constraint is generated all the
    // same, and flagged (§Scheduling constraints on occurrences).
    task.hard_constraint_violated = hard_violated(&task, reader);
    task
}

/// When generation last ran for routine `id` here; 0 when it never has.
fn read_materialized_until(conn: &rusqlite::Connection, id: &[u8; 16]) -> Result<u64, EngineError> {
    let v: Option<i64> = conn
        .query_row(
            "SELECT materialized_until_ms FROM routines WHERE id = ?",
            params![&id[..]],
            |r| r.get(0),
        )
        .optional()?;
    Ok(u64::try_from(v.unwrap_or(0).max(0)).unwrap_or(0))
}

fn set_materialized_until(tx: &Transaction<'_>, id: &[u8; 16], ms: u64) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE routines SET materialized_until_ms = ? WHERE id = ?",
        params![i64::try_from(ms).unwrap_or(i64::MAX), &id[..]],
    )?;
    Ok(())
}
