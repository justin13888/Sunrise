//! A routine's streak: the write a completion makes of it, and what a read
//! shows of it now.

use super::super::ids::ms_to_ts;
use super::super::write::PatchBuilder;
use super::super::{Engine, EngineError};
use super::rows::read_routine;
use crate::inner_op::InnerOp;
use rusqlite::Transaction;
use sunrise_domain::{occurrence_key_at, parse_occurrence_key, Routine, StreakOutcome, Task};
use sunrise_id::EntityRef;
use sunrise_storage::Db;

/// The routine write a completion's streak advance makes: the keys of the
/// occurrences it counted on time.
pub(in crate::engine) struct StreakWrite {
    /// The routine whose streak advances.
    routine: EntityRef,
    /// The occurrence keys completed within their grace window, sorted.
    on_time: Vec<String>,
}

impl StreakWrite {
    /// The advance of `routine`, which counted the occurrences `on_time`
    /// within their grace window.
    pub(in crate::engine) fn new(routine: EntityRef, mut on_time: Vec<String>) -> Self {
        on_time.sort();
        Self { routine, on_time }
    }

    /// The op it is written as, if any: the `Patch` that adds the on-time keys
    /// to `streak_keys`, from which every replica derives the streak (ADR-0065,
    /// clarification D17). A key added by a concurrent completion of another
    /// occurrence on another device survives beside it, so both count (#331). A
    /// completion past its grace window adds no key, which is what makes it a
    /// miss, so it writes nothing (`docs/02-domain/routines-and-recurrence.md`
    /// §Streak).
    pub(in crate::engine) fn op_in(
        &self,
        tx: &Transaction<'_>,
    ) -> rusqlite::Result<Option<InnerOp>> {
        if self.on_time.is_empty() {
            return Ok(None);
        }
        let keys = self
            .on_time
            .iter()
            .map(|k| ciborium::value::Value::Text(k.clone()))
            .collect();
        PatchBuilder::new(self.routine)
            .edit("streak_keys", keys, Vec::new())
            .build(tx)
    }
}

impl Engine {
    /// Advance the owning Routine's streak for a task that just went `done`.
    ///
    /// Returns the `RoutineUpdate` op that carries the advanced Routine, or
    /// `None` when there is nothing to emit: the task is not
    /// routine-generated, its routine is gone, it carries no occurrence
    /// instant, or the occurrence was already counted (the idempotency key set
    /// makes a `done -> todo -> done` round trip a no-op).
    ///
    /// The streak key is the occurrence's intended key, recovered from the
    /// task id ([`Routine::occurrence_key_of`]), so it is the key the task id
    /// and a skip use even on a day the DST rule moved the occurrence (#331).
    /// The grace window runs from the occurrence's due instant for the reader.
    pub(in crate::engine) fn streak_advance(
        &self,
        db: &mut Db,
        task: &Task,
        now_ms: u64,
    ) -> Result<Option<StreakWrite>, EngineError> {
        let (Some(rid), Some(_)) = (task.routine_id, task.routine_occurrence) else {
            return Ok(None);
        };
        let Some(mut routine) = read_routine(db.conn(), rid.bytes())? else {
            return Ok(None);
        };
        let Some((key, outcome)) = self.advance_streak_of(&mut routine, task, now_ms, now_ms)
        else {
            return Ok(None);
        };
        let on_time = (outcome == StreakOutcome::Incremented).then_some(key);
        Ok(Some(StreakWrite::new(rid, on_time.into_iter().collect())))
    }

    /// Record `task`'s completion in `routine`'s streak, in memory: what
    /// [`Self::streak_advance`] writes, and what a bulk completion of several
    /// occurrences of one routine applies to it once per occurrence. Returns
    /// the occurrence's key and what the completion did, or `None` when the
    /// streak did not move: an occurrence already counted does not.
    ///
    /// `done_ms` is when the work was done, which the grace window reads: now
    /// for an ordinary completion, the backdated moment for one made with
    /// `Command::Triage`'s Already done (ADR-0047 §4), so a late click does
    /// not break a streak the work did not break.
    pub(in crate::engine) fn advance_streak_of(
        &self,
        routine: &mut Routine,
        task: &Task,
        done_ms: u64,
        now_ms: u64,
    ) -> Option<(String, StreakOutcome)> {
        let occurrence_at = task.routine_occurrence?;
        // A key no expansion near the occurrence has (the rule was edited
        // since) falls back to the occurrence's wall clock in the routine's
        // zone, the key this build counted before #331.
        let key = routine
            .occurrence_key_of(&task.id, occurrence_at)
            .or_else(|| occurrence_key_at(&routine.timezone, occurrence_at).ok())?;
        let reader = self.device_zone();
        let due = parse_occurrence_key(&key)
            .and_then(|c| routine.occurrence_instant(c, &reader))
            .unwrap_or(occurrence_at);
        let outcome =
            routine.record_occurrence_completion(&key, due, ms_to_ts(done_ms.cast_signed()));
        if outcome == StreakOutcome::Duplicate {
            return None;
        }
        routine.updated_at = ms_to_ts(now_ms.cast_signed());
        Some((key, outcome))
    }

    /// `routine` with its streak as a read shows it at `now_ms`: the stored
    /// streak, with the occurrences after the newest key that lapsed since
    /// applied as misses ([`Routine::streak_as_of`]). Stored streak fields
    /// are as of the newest key, a function of the data; "as of now" is a
    /// function of the clock, so it is applied here, at read time, and never
    /// written (ADR-0065 §5).
    ///
    /// `shifts` are the vault's live shifts ([`super::super::shift::keyed_shifts`]):
    /// an occurrence the routine's policy held back while one covered it is
    /// neither counted nor missed, in the stored streak and as of now alike
    /// (ADR-0073 §4). The stored fields are derived with no shift, so with
    /// any shift they are derived again here, from the same keys.
    pub(in crate::engine) fn streak_now(
        &self,
        mut routine: Routine,
        shifts: &[(EntityRef, sunrise_domain::Shift)],
        now_ms: u64,
    ) -> Routine {
        let now = ms_to_ts(i64::try_from(now_ms).unwrap_or(i64::MAX));
        let policy = routine.shift_policy.clone();
        if !shifts.is_empty() {
            routine
                .derived_streak_across(shifts, &policy)
                .apply_to(&mut routine);
        }
        routine
            .streak_as_of_across(now, &self.device_zone(), shifts, &policy)
            .apply_to(&mut routine);
        routine
    }
}
