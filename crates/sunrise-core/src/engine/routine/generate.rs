//! Generation: the tasks a routine's rule makes ahead of the clock, and the
//! ones it makes for occurrences missed while no device was looking.
//!
//! The two halves are bounded differently. The future is expanded whole on
//! every run, from now to the rule's horizon, so nothing that changes what a
//! routine generates (its rule, its zone, a shift, a skip taken back) can
//! leave a gap. The past is looked at once: only what came due after both the
//! routine's last change ([`Changed`]) and `routines.materialized_until_ms`,
//! the moment generation last ran here, is caught up, under the routine's
//! policy. The change is synced and the moment is not, so the change is the
//! bound a device that has never generated goes by: what was due before it
//! was due under a routine this one no longer says anything of, and is not
//! called missed.

use super::super::ids::{domain_bytes, ms_to_ts};
use super::super::{Engine, EngineError};
use super::occurrences::{hard_violated, presence, Presence};
use super::rows::{read_routine, read_routines};
use super::settle::{shifts_changed, Changed};
use crate::commands::CommandResult;
use crate::inner_op::InnerOp;
use jiff::tz::TimeZone;
use rusqlite::{params, OptionalExtension, Transaction};
use std::collections::BTreeSet;
use sunrise_domain::{
    catchup_title, materialization_horizon_days, Routine, RoutineCatchupPolicy, ShiftPolicy,
    ShiftedOccurrence, Task, TaskState, Unknowns,
};
use sunrise_id::{EntityKind, EntityRef};
use sunrise_storage::Db;

/// How long after generation last ran here an open leaves it to what runs
/// next. Every horizon is far longer, so nothing due is missing meanwhile.
const FRESH_MS: u64 = 86_400_000;

impl Engine {
    /// Whether opening the vault may leave generation to the sync driver and
    /// the timer: another device may have changed a routine since this one
    /// last heard, and every routine that generates was generated from within
    /// the day and has not changed since.
    ///
    /// Only what saves writing occurrences to take back again: generation
    /// settles them whenever it runs (`Engine::settle_occurrences`).
    pub(crate) fn generation_can_wait(&self, db: &Db, now_ms: u64) -> Result<bool, EngineError> {
        let me = self.keychain.device_id();
        let since = i64::try_from(now_ms.saturating_sub(FRESH_MS)).unwrap_or(i64::MAX);
        Ok(db.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM devices d WHERE d.device_id != ?1
                 AND NOT EXISTS (SELECT 1 FROM device_revocations r
                     WHERE r.device_id = d.device_id))
             AND NOT EXISTS (SELECT 1 FROM routines r
                 WHERE r.deleted = 0 AND r.archived = 0
                   AND (r.paused = 0 OR r.paused_until_ms IS NOT NULL)
                   AND (r.materialized_until_ms < ?2 OR r.lww_hlc_ms > r.materialized_until_ms))",
            params![&me[..], since],
            |r| r.get(0),
        )?)
    }

    pub(in crate::engine) fn materialize_routines(
        &self,
        db: &mut Db,
        now_ms: u64,
    ) -> Result<CommandResult, EngineError> {
        self.settle_occurrences(db, now_ms)?;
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
        self.generate_ahead(db, routine, now_ms, false)
    }

    /// [`Self::materialize_one_routine`], of a routine that `begins` now when
    /// it does: the user has just made it, and what its anchor puts in the
    /// past they asked for.
    pub(in crate::engine) fn generate_ahead(
        &self,
        db: &mut Db,
        routine: &Routine,
        now_ms: u64,
        begins: bool,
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
        let now = ms_to_ts(now_ms.cast_signed());
        let mut since = Changed::read(db.conn(), routine.id, now)?.generation;
        if routine.shift_policy != ShiftPolicy::Unchanged {
            since = shifts_changed(db.conn())?.map_or(since, |at| at.max(since));
        }
        since = since.max(ms_to_ts(i64::try_from(marker).unwrap_or(i64::MAX)));
        let from_ms = if begins {
            starts_ms
        } else {
            starts_ms.max(u64::try_from(since.min(now).as_millisecond()).unwrap_or(0))
        };
        let end_ms = now_ms.saturating_add(horizon_ms);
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
        let has_deadline = routine.template.hard_due_offset.is_some();
        for o in occurrences {
            let id = routine.occurrence_task_id(&o.occurrence.key);
            let held = presence(db.conn(), id.bytes())?;
            if o.occurrence.at > now {
                if held != Presence::Held {
                    jobs.push((o, None));
                }
            } else if held != Presence::Absent {
                // A catch-up already stands for the ones before it.
                if routine.catchup_policy == RoutineCatchupPolicy::Merge {
                    missed.clear();
                }
            } else if begins || o.occurrence.at > since {
                // A hard deadline is missed, not lapsed: each occurrence that
                // had one is generated, late, whatever the policy
                // (§Deadlines).
                if has_deadline && o.occurrence.at >= routine.created_at {
                    jobs.push((o, None));
                } else {
                    missed.push(o);
                }
            }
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
        never_stale: false,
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
