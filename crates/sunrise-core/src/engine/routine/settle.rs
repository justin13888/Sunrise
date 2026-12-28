//! What a merge leaves of a routine's occurrences, settled.
//!
//! A command takes back what its own edit drops (`Engine::edit_series`), but
//! it knows only this device's occurrences. Another device may have generated
//! from the routine as it was, or changed it too, and an older build left more
//! behind. So generation looks at every routine that has open occurrences,
//! stopped ones included, and takes back each untouched one the merged routine
//! does not have ([`Engine::surplus`]), on whichever device runs it.
//!
//! Two devices never undo each other's work here. What is surplus and what
//! generation gives back are read off the same merged routine and never
//! overlap, and an occurrence both take back is one tombstone made twice.

use super::super::ids::{blob16, ms_to_ts};
use super::super::merge::{encode_value, SKIPPABLE, UNEDITED, UNTOUCHED};
use super::super::task::{read_task, ref_of};
use super::super::{Engine, EngineError};
use super::completion::resolved_at;
use super::occurrences::{
    generated_tombstone, hard_violated, occurrence_key_of_task, planned_after, planned_civil,
    put_deadlines, template_onto,
};
use super::rows::read_routine;
use ciborium::value::Value;
use jiff::civil::DateTime;
use jiff::Timestamp;
use rusqlite::params;
use std::collections::BTreeMap;
use sunrise_domain::{Occurrence, Routine, ShiftPolicy, Task};
use sunrise_id::{EntityKind, EntityRef};
use sunrise_storage::Db;

/// The registers that say which occurrences a routine has.
const OCCURRENCES: [&str; 5] = ["rrule", "starts_at", "ends_at", "archived", "deleted"];
/// The registers beside those that decide what generation makes of the past:
/// when an occurrence comes due, whether the routine was generating then, and
/// what a missed one becomes.
const GENERATION: [&str; 6] = [
    "timezone",
    "paused",
    "paused_until",
    "shift_policy",
    "catchup_policy",
    "template.hard_due_offset",
];

/// When a routine was last changed, read off its merged registers, so every
/// device that holds the same ops reads the same.
///
/// A register keeps its last write only, so nothing before one of these is
/// known: an occurrence from before may have been due under another rule, or
/// under none.
#[derive(Debug, Clone, Copy)]
pub(in crate::engine) struct Changed {
    /// Which occurrences it has.
    occurrences: Timestamp,
    /// That, or what generation makes of the past.
    pub(in crate::engine) generation: Timestamp,
    /// Its pause.
    pub(in crate::engine) pause: Timestamp,
}

impl Changed {
    /// A routine being changed at `now`, before the change is written.
    pub(in crate::engine) const fn at(now: Timestamp) -> Self {
        Self {
            occurrences: now,
            generation: now,
            pause: now,
        }
    }

    /// When routine `id` was last changed. A register nothing wrote was not
    /// changed; a routine with none of them reads as changed at `now`.
    pub(in crate::engine) fn read(
        conn: &rusqlite::Connection,
        id: EntityRef,
        now: Timestamp,
    ) -> Result<Self, EngineError> {
        let mut stmt =
            conn.prepare("SELECT field, hlc_ms FROM merge_registers WHERE entity_id = ?")?;
        let written = stmt
            .query_map(params![&id.bytes()[..]], |r| {
                Ok((r.get::<_, String>(0)?, ms_to_ts(r.get(1)?)))
            })?
            .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
        let last = |fields: &[&str]| fields.iter().filter_map(|f| written.get(*f)).max().copied();
        let occurrences = last(&OCCURRENCES);
        Ok(Self {
            occurrences: occurrences.unwrap_or(now),
            generation: last(&GENERATION).max(occurrences).unwrap_or(now),
            pause: last(&["paused", "paused_until"]).unwrap_or(now),
        })
    }
}

/// When a context shift was last written or deleted: before it, nothing says
/// whether one covered an occurrence.
pub(in crate::engine) fn shifts_changed(
    conn: &rusqlite::Connection,
) -> rusqlite::Result<Option<Timestamp>> {
    let ms: Option<i64> = conn.query_row(
        "SELECT MAX(head_hlc_ms) FROM merge_entities WHERE kind = 'shift'",
        [],
        |r| r.get(0),
    )?;
    Ok(ms.map(ms_to_ts))
}

/// What was done to an open occurrence nobody worked on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    /// Nothing.
    Untouched,
    /// No user wrote it, but something refers to it.
    Referred,
    /// A user gave it back: only a skip after that takes it again.
    GivenBack,
}

/// Every routine's open occurrences nobody worked on, by routine.
fn open_by_routine(
    conn: &rusqlite::Connection,
) -> Result<BTreeMap<EntityRef, Vec<(EntityRef, Held)>>, EngineError> {
    let sql = format!(
        "SELECT routine_id, id, {UNEDITED}, {UNTOUCHED} FROM tasks
         WHERE routine_id IS NOT NULL AND deleted = 0
           AND state NOT IN ('done', 'cancelled') AND (({UNEDITED}) OR ({SKIPPABLE}))
         ORDER BY id"
    );
    let mut out: BTreeMap<EntityRef, Vec<(EntityRef, Held)>> = BTreeMap::new();
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| {
        Ok((
            blob16(&r.get::<_, Vec<u8>>(0)?),
            ref_of(EntityKind::Task, &r.get::<_, Vec<u8>>(1)?),
            match (r.get(2)?, r.get(3)?) {
                (_, true) => Held::Untouched,
                (true, false) => Held::Referred,
                (false, false) => Held::GivenBack,
            },
        ))
    })?;
    for row in rows {
        let (routine, task, held) = row?;
        out.entry(EntityRef::new(EntityKind::Routine, routine))
            .or_default()
            .push((task, held));
    }
    Ok(out)
}

/// Whether `routine` skips `task`, an occurrence of its calendar rule that a
/// user gave back, by a skip made after that. A device that skips one it does
/// not hold live leaves it to the one that does, and an occurrence restored
/// after its skip was asked for since.
fn skipped_since(
    conn: &rusqlite::Connection,
    routine: &Routine,
    task: &Task,
) -> Result<bool, EngineError> {
    if routine.repeats_after_completion() || routine.skipped_keys.is_empty() {
        return Ok(false);
    }
    let Some(key) = occurrence_key_of_task(routine, task).filter(|k| routine.is_skipped(k)) else {
        return Ok(false);
    };
    let element = encode_value(&Value::serialized(&key).unwrap_or(Value::Null))?;
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM merge_orset_adds a
             WHERE a.entity_id = ?1 AND a.field = 'skipped_keys' AND a.element = ?2
               AND NOT EXISTS (SELECT 1 FROM merge_orset_removes x
                   WHERE x.entity_id = a.entity_id AND x.field = a.field
                     AND x.element = a.element AND x.tag_stream = a.tag_stream
                     AND x.tag_device = a.tag_device AND x.tag_seq = a.tag_seq)
               AND NOT EXISTS (SELECT 1 FROM entity_versions v
                   WHERE v.entity_id = ?3 AND v.origin != 'generated'
                     AND (v.hlc_ms, v.hlc_logical, v.device)
                       > (a.hlc_ms, a.hlc_logical, a.tag_device)))",
        params![&routine.id.bytes()[..], element, &task.id.bytes()[..]],
        |r| r.get(0),
    )?)
}

/// `task` as the occurrence of `routine` its plan names, for a reader in
/// `reader`; `None` when it has no such plan.
pub(in crate::engine) fn occurrence_of_task(
    task: &Task,
    routine: &Routine,
    reader: &jiff::tz::TimeZone,
) -> Option<Occurrence> {
    let civil = planned_civil(task)?;
    Some(Occurrence {
        // What asks looks at when it falls, not at what it is called.
        key: String::new().into(),
        civil,
        at: routine.occurrence_instant(civil, reader)?,
    })
}

impl Engine {
    /// Bring every routine's open occurrences in line with it as it is
    /// merged: take back the surplus, and re-plan and rewrite the ones ahead
    /// that another device made from the routine as it was.
    pub(super) fn settle_occurrences(&self, db: &mut Db, now_ms: u64) -> Result<(), EngineError> {
        let now = ms_to_ts(now_ms.cast_signed());
        for (rid, held) in open_by_routine(db.conn())? {
            // An occurrence may be here before its routine is.
            let Some(routine) = read_routine(db.conn(), rid.bytes())? else {
                continue;
            };
            let mut open = Vec::with_capacity(held.len());
            let mut untouched = Vec::with_capacity(held.len());
            let mut dropped = Vec::new();
            for (id, how) in held {
                let Some(task) = read_task(db.conn(), id.bytes())? else {
                    continue;
                };
                match how {
                    Held::Untouched => untouched.push(task),
                    Held::Referred => open.push(task),
                    Held::GivenBack => {
                        if skipped_since(db.conn(), &routine, &task)? {
                            dropped.push(task);
                        }
                    }
                }
            }
            let changed = Changed::read(db.conn(), rid, now)?;
            dropped.extend(self.surplus(db.conn(), &routine, &untouched, changed, now)?);
            untouched.retain(|t| !dropped.iter().any(|d| d.id == t.id));
            let mut rewritten = Vec::new();
            if !routine.archived && !routine.deleted {
                let routine = with_live_contexts(db.conn(), &routine)?;
                for (tasks, movable) in [(&untouched, true), (&open, false)] {
                    for t in tasks {
                        rewritten.extend(self.as_merged(&routine, t, movable, now));
                    }
                }
            }
            if dropped.is_empty() && rewritten.is_empty() {
                continue;
            }
            db.with_tx(|tx| -> rusqlite::Result<()> {
                for t in &dropped {
                    if let Some((op, stream)) = generated_tombstone(tx, t)? {
                        self.append_and_fold(tx, &op, &stream, now_ms)?;
                    }
                }
                for t in &rewritten {
                    if let Some((op, stream)) = Self::generated_update(tx, t)? {
                        self.append_and_fold(tx, &op, &stream, now_ms)?;
                    }
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    /// Which of `untouched`, the open occurrences of `routine` nobody touched,
    /// the engine takes back, `routine` having last been `changed` then.
    ///
    /// Of a **stopped** routine, archived or deleted: each planned after it
    /// stopped, and the open one of a series that repeats after completion.
    ///
    /// Of a **calendar** rule:
    ///
    /// - each planned after the change that its rule and end do not have, and
    ///   each it skips, whenever it is planned;
    /// - each of the series that repeated after completion, which has ended;
    /// - each made, by a device that had not heard, for a time the routine
    ///   was paused, or late for one that came due before the change.
    ///
    /// Of a rule that repeats **after completion**: each calendar occurrence
    /// from the day the series begins, the open one when the one before it is
    /// open again or the routine ends before it, and one made while paused.
    ///
    /// A rule this build cannot follow takes back nothing while it runs: what
    /// a newer build made of it is not this one's to judge.
    pub(in crate::engine) fn surplus(
        &self,
        conn: &rusqlite::Connection,
        routine: &Routine,
        untouched: &[Task],
        changed: Changed,
        now: Timestamp,
    ) -> Result<Vec<Task>, EngineError> {
        let stopped = routine.archived || routine.deleted;
        if untouched.is_empty() || !(stopped || routine.rrule.is_understood()) {
            return Ok(Vec::new());
        }
        let reader = self.device_zone();
        let since = changed.occurrences.min(now);
        let ids: Vec<EntityRef> = untouched.iter().map(|t| t.id).collect();
        let places: BTreeMap<EntityRef, u32> = routine
            .places(&ids)
            .into_iter()
            .map(|(place, id)| (id, place))
            .collect();
        let after_completion = routine.repeats_after_completion();
        let series = if after_completion {
            Self::places_in(conn, routine)?
        } else {
            BTreeMap::new()
        };
        let begins = routine.anchor_civil().map(DateTime::date);
        let mut out = Vec::new();
        for t in untouched {
            let ahead = planned_after(t, since, &reader);
            let place = places.get(&t.id);
            let occurrence = occurrence_of_task(t, routine, &reader);
            // Made while paused, by a device that had not heard.
            let made_paused = t.created_at > changed.pause
                && occurrence
                    .as_ref()
                    .is_some_and(|o| routine.is_paused_at(o, &reader));
            let gone = if let Some(place) = place {
                stopped
                    || !after_completion
                    || made_paused
                    || planned_civil(t).is_some_and(|c| !routine.within_end(c))
                    || series
                        .get(&(place - 1))
                        .is_some_and(|before| resolved_at(before, &reader).is_none())
            } else {
                // Late for a time the merged routine says nothing of. What
                // came due before there was a routine is the backlog it was
                // made with.
                let made_late = t.created_at > changed.generation
                    && t.routine_occurrence
                        .is_some_and(|due| due <= changed.generation && due > routine.created_at);
                let has = if stopped {
                    !ahead
                } else if after_completion {
                    !ahead && planned_civil(t).map(DateTime::date) < begins
                } else {
                    match occurrence_key_of_task(routine, t) {
                        Some(key) if routine.is_skipped(&key) => false,
                        Some(key) => !ahead || routine.produces(&key),
                        None => !ahead,
                    }
                };
                !has || made_late || made_paused
            };
            if gone {
                out.push(t.clone());
            }
        }
        Ok(out)
    }

    /// `task`, an open occurrence of `routine` nobody has edited, as the
    /// merged routine has it, when that is not how it is: planned at its key
    /// in the routine's zone when `movable`, and with the template's fields.
    /// One already due is only ever rid of a deadline the routine no longer
    /// gives.
    fn as_merged(
        &self,
        routine: &Routine,
        task: &Task,
        movable: bool,
        now: Timestamp,
    ) -> Option<Task> {
        let reader = self.device_zone();
        let mut next = task.clone();
        if planned_after(task, now, &reader) || routine.repeats_after_completion() {
            // One a shift re-anchors is planned in the shift's zone, and a
            // view shows it where the routine has it once none does.
            let anchored = routine.shift_policy.effective() != ShiftPolicy::ShiftTz;
            let civil = (movable && anchored)
                .then(|| occurrence_key_of_task(routine, task))
                .flatten()
                .and_then(|key| routine.occurrence_civil(&key));
            if let Some(civil) = civil {
                next.planned_at = Some(routine.occurrence_time(civil));
            }
            next = template_onto(next, routine, now, &reader);
        } else if task.hard_due_at.is_some() && routine.template.hard_due_offset.is_none() {
            put_deadlines(&mut next, routine, now, &reader);
        }
        if next == *task {
            return None;
        }
        next.hard_constraint_violated = hard_violated(&next, &reader);
        next.updated_at = now;
        Some(next)
    }
}

/// `routine` with only the contexts of its template a task shows: a task's
/// row leaves out a deleted one, so a template naming it would never match.
fn with_live_contexts(
    conn: &rusqlite::Connection,
    routine: &Routine,
) -> Result<Routine, EngineError> {
    let mut out = routine.clone();
    let mut stmt = conn.prepare("SELECT 1 FROM contexts WHERE id = ? AND deleted = 1")?;
    let mut live = Vec::with_capacity(out.template.contexts.len());
    for c in &routine.template.contexts {
        if !stmt.exists(params![&c.bytes()[..]])? {
            live.push(*c);
        }
    }
    out.template.contexts = live;
    Ok(out)
}
