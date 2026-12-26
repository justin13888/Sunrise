//! A routine's streak: the write a completion makes of it, and what a read
//! shows of it now.

use super::super::ids::ms_to_ts;
use super::super::write::PatchBuilder;
use super::super::{Engine, EngineError};
use super::rows::read_routine;
use crate::inner_op::InnerOp;
use rusqlite::Transaction;
use sunrise_domain::{occurrence_key_at, OccurrenceKey, Routine, Task};
use sunrise_id::EntityRef;
use sunrise_storage::Db;

/// The routine write a completion makes: the keys of the occurrences done
/// within their grace window.
pub(in crate::engine) struct StreakWrite {
    /// The routine whose streak advances.
    routine: EntityRef,
    /// The keys, sorted by their text.
    on_time: Vec<OccurrenceKey>,
}

impl StreakWrite {
    /// The advance of `routine`, whose occurrences `on_time` were done within
    /// their grace window; `None` when there are none.
    pub(in crate::engine) fn new(
        routine: EntityRef,
        mut on_time: Vec<OccurrenceKey>,
    ) -> Option<Self> {
        on_time.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        (!on_time.is_empty()).then_some(Self { routine, on_time })
    }

    /// The op it is written as: the `Patch` that adds the keys to
    /// `streak_keys`, from which every replica derives the streak. A key added
    /// by a concurrent completion of another occurrence on another device
    /// survives beside it, so both count (#331).
    pub(in crate::engine) fn op_in(
        &self,
        tx: &Transaction<'_>,
    ) -> rusqlite::Result<Option<InnerOp>> {
        let keys = self
            .on_time
            .iter()
            .map(|k| ciborium::value::Value::Text(k.to_string()))
            .collect();
        PatchBuilder::new(self.routine)
            .edit("streak_keys", keys, Vec::new())
            .build(tx)
    }
}

impl Engine {
    /// What `task`, which just went `done`, adds to its routine's streak: the
    /// key of the occurrence, when it was done on time and not counted
    /// already, so a `done -> todo -> done` round trip counts once. `None` for
    /// a task no routine made, and for one done past its grace window, which
    /// adds nothing and is a miss by that.
    pub(in crate::engine) fn streak_advance(
        &self,
        db: &Db,
        task: &Task,
        now_ms: u64,
    ) -> Result<Option<StreakWrite>, EngineError> {
        let Some(rid) = task.routine_id else {
            return Ok(None);
        };
        let Some(routine) = read_routine(db.conn(), rid.bytes())? else {
            return Ok(None);
        };
        let key = self.counted_on_time(db.conn(), &routine, task, now_ms)?;
        Ok(StreakWrite::new(rid, key.into_iter().collect()))
    }

    /// The key `task`'s completion at `done_ms` adds to `routine`'s streak, if
    /// any.
    ///
    /// `done_ms` is when the work was done, which the grace window reads: now
    /// for an ordinary completion, the backdated moment for one made with
    /// `Command::Triage`'s Already done (ADR-0047 §4), so a late click does
    /// not break a streak the work did not break. The window runs from the
    /// occurrence's due instant for this device's reader.
    pub(in crate::engine) fn counted_on_time(
        &self,
        conn: &rusqlite::Connection,
        routine: &Routine,
        task: &Task,
        done_ms: u64,
    ) -> Result<Option<OccurrenceKey>, EngineError> {
        let Some(occurrence_at) = task.routine_occurrence else {
            return Ok(None);
        };
        // A key no expansion near the occurrence has (the rule was edited
        // since) falls back to the occurrence's wall clock in the routine's
        // zone. A rule that repeats after completion has no such key: an
        // occurrence that is none of its places is of a series that ended.
        let key = match Self::key_of(conn, routine, task)? {
            Some(k) => k,
            None if routine.repeats_after_completion() => return Ok(None),
            None => match occurrence_key_at(&routine.timezone, occurrence_at) {
                Ok(k) => k,
                Err(_) => return Ok(None),
            },
        };
        if routine.streak_key_seen(&key) {
            return Ok(None);
        }
        let reader = self.device_zone();
        let due = key
            .civil()
            .and_then(|c| routine.occurrence_instant(c, &reader))
            .unwrap_or(occurrence_at);
        Ok(routine
            .is_on_time(due, ms_to_ts(done_ms.cast_signed()))
            .then_some(key))
    }
}
