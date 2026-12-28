//! A routine that repeats after it was last done (ADR-0082): which of its
//! occurrences it has, and the next one.
//!
//! Its occurrences are `#1`, `#2` and so on, and at most the highest is open.
//! Whatever resolves that one, completing it, dropping it, skipping it or
//! deleting it, on any path a task is written by, makes the next in the same
//! atomic group ([`Engine::follow_completions`]), and reopening it takes the
//! next one back. Generation fills a gap a build that does not know the rule
//! left ([`Engine::fill_completion_gap`]).

use super::super::ids::{domain_bytes, ms_to_ts};
use super::super::merge::to_sql;
use super::super::task::read_task;
use super::super::task::ref_of;
use super::super::{Engine, EngineError};
use super::generate::{build_routine_task, is_stopped};
use super::occurrences::{generated_tombstone, is_untouched, planned_civil, presence, Presence};
use super::rows::read_routine;
use crate::inner_op::{InnerOp, PatchPayload};
use ciborium::value::Value;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::Timestamp;
use rusqlite::{params, Transaction};
use std::collections::BTreeMap;
use sunrise_domain::{
    active_shift, DueOccurrence, Occurrence, OccurrenceKey, PastPlace, Routine, RoutineView, Shift,
    ShiftedOccurrence, SkippedOccurrence, SunriseTime, Task, TaskState,
};
use sunrise_id::{EntityKind, EntityRef};

/// The fields of a task that say whether an occurrence is resolved.
const RESOLVING: [&str; 4] = ["state", "completed_at", "deleted", "archived"];

/// When `task` was resolved for a reader in `reader`: done, dropped, deleted
/// or archived. `None` while it is open.
pub(super) fn resolved_at(task: &Task, reader: &TimeZone) -> Option<Timestamp> {
    match task.state {
        TaskState::Done => Some(
            task.completed_at
                .as_ref()
                .and_then(|t| t.resolve_in(reader))
                .unwrap_or(task.updated_at),
        ),
        TaskState::Cancelled => Some(task.updated_at),
        _ if task.deleted || task.archived => Some(task.updated_at),
        _ => None,
    }
}

/// `task` with the registers `patch` sets that decide whether it is resolved.
fn after_patch(task: &Task, patch: &PatchPayload, now: Timestamp) -> Task {
    let mut out = task.clone();
    out.updated_at = now;
    for name in RESOLVING {
        let Some(value) = patch.fields.get(name).and_then(|op| {
            op.0.as_map()?
                .iter()
                .find(|(k, _)| k.as_text() == Some("set"))
                .map(|(_, v)| v)
        }) else {
            continue;
        };
        match name {
            "state" => {
                if let Some(s) = value.as_text() {
                    out.state = TaskState::from_raw(s);
                }
            }
            "completed_at" => {
                out.completed_at = match value {
                    Value::Null => None,
                    v => v.deserialized::<SunriseTime>().ok(),
                }
            }
            "deleted" => out.deleted = value.as_bool().unwrap_or(out.deleted),
            _ => out.archived = value.as_bool().unwrap_or(out.archived),
        }
    }
    out
}

impl Engine {
    /// The occurrences of `routine`, which repeats after completion, by their
    /// place in the series: every one it has a task for, resolved ones
    /// included, but not one the engine took back.
    pub(in crate::engine) fn places_in(
        conn: &rusqlite::Connection,
        routine: &Routine,
    ) -> Result<BTreeMap<u32, Task>, EngineError> {
        let mut out = BTreeMap::new();
        for (place, id) in Self::all_places(conn, routine)? {
            if presence(conn, id.bytes())? != Presence::Held {
                continue;
            }
            if let Some(task) = read_task(conn, id.bytes())? {
                out.insert(place, task);
            }
        }
        Ok(out)
    }

    /// The task id at each place of `routine`'s series, taken back or not.
    fn all_places(
        conn: &rusqlite::Connection,
        routine: &Routine,
    ) -> Result<BTreeMap<u32, EntityRef>, EngineError> {
        let mut stmt = conn.prepare("SELECT id FROM tasks WHERE routine_id = ?")?;
        let ids = stmt
            .query_map(params![&routine.id.bytes()[..]], |r| r.get::<_, Vec<u8>>(0))?
            .map(|r| r.map(|raw| ref_of(EntityKind::Task, &raw)))
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(routine.places(&ids))
    }

    /// The key of the occurrence of `routine` whose task is `task`: its place
    /// in the series, or the calendar key its id was derived from.
    pub(in crate::engine) fn key_of(
        conn: &rusqlite::Connection,
        routine: &Routine,
        task: &Task,
    ) -> Result<Option<OccurrenceKey>, EngineError> {
        if routine.repeats_after_completion() {
            return Ok(Self::all_places(conn, routine)?
                .into_iter()
                .find(|(_, id)| *id == task.id)
                .map(|(place, _)| OccurrenceKey::of_place(place)));
        }
        Ok(super::occurrence_key_of_task(routine, task))
    }

    /// The occurrence that follows the ones in `places`, when one is due to be
    /// made: the first at the anchor, or, once the highest is resolved, the
    /// next, counted from the day it was resolved in this device's zone.
    ///
    /// Never before the anchor, before `from`, or before a pause that has run
    /// out; never one past the routine's end; none while it is stopped or
    /// paused.
    pub(in crate::engine) fn next_place(
        &self,
        routine: &Routine,
        places: &BTreeMap<u32, Task>,
        from: Option<Date>,
        now: Timestamp,
    ) -> Option<ShiftedOccurrence> {
        if is_stopped(routine) || !routine.rrule.is_understood() {
            return None;
        }
        let reader = self.device_zone();
        let day = |at: Timestamp| at.to_zoned(reader.clone()).date();
        let resumed = if routine.paused {
            let until = routine.paused_until.as_ref()?.resolve_in(&reader)?;
            if until > now {
                return None;
            }
            Some(day(until))
        } else {
            None
        };
        let anchor = routine.anchor_civil()?;
        let (place, civil) = match places.last_key_value() {
            None => (1, anchor),
            Some((n, last)) => {
                let resolved = resolved_at(last, &reader)?;
                (n.checked_add(1)?, routine.civil_after(day(resolved))?)
            }
        };
        let civil = [from, resumed]
            .into_iter()
            .flatten()
            .map(|d| d.to_datetime(anchor.time()))
            .fold(civil.max(anchor), std::cmp::max);
        self.at_place(routine, place, civil)
    }

    /// The occurrence of `routine` at `place`, planned at `civil`; `None` past
    /// the routine's end.
    fn at_place(
        &self,
        routine: &Routine,
        place: u32,
        civil: jiff::civil::DateTime,
    ) -> Option<ShiftedOccurrence> {
        if !routine.within_end(civil) {
            return None;
        }
        Some(ShiftedOccurrence {
            planned_at: routine.occurrence_time(civil),
            occurrence: Occurrence {
                key: OccurrenceKey::of_place(place),
                civil,
                at: routine.occurrence_instant(civil, &self.device_zone())?,
            },
            reanchored: false,
        })
    }

    /// The open occurrence of `routine`, and where an edit of its rule re-plans
    /// it: the day the edited rule gives it, and no earlier than the day it
    /// was made; nowhere when the routine now ends before it. `None` when
    /// nothing is open, or the highest is touched.
    pub(in crate::engine) fn replanned_place(
        &self,
        conn: &rusqlite::Connection,
        routine: &Routine,
    ) -> Result<Option<(Task, Option<ShiftedOccurrence>)>, EngineError> {
        let mut places = Self::places_in(conn, routine)?;
        let Some((place, open)) = places.pop_last() else {
            return Ok(None);
        };
        let reader = self.device_zone();
        if resolved_at(&open, &reader).is_some() || !is_untouched(conn, open.id)? {
            return Ok(None);
        }
        let made = open.created_at.to_zoned(reader.clone()).date();
        let anchor = routine.anchor_civil();
        let civil = match places.get(&(place - 1)) {
            None => anchor.filter(|_| place == 1),
            Some(last) => resolved_at(last, &reader)
                .and_then(|at| routine.civil_after(at.to_zoned(reader).date()))
                .zip(anchor)
                .map(|(c, a)| c.max(a).max(made.to_datetime(a.time()))),
        };
        // A rule this build cannot follow leaves the plan it has.
        let Some(civil) = civil else {
            return Ok(None);
        };
        Ok(Some((open, self.at_place(routine, place, civil))))
    }

    /// The writes that follow from `written`, one commit's own: for each
    /// routine that repeats after completion, the occurrence that comes after
    /// one the commit resolves, and the taking back of the one that came
    /// after one it reopens, when that is untouched (ADR-0082 §4, §7).
    ///
    /// Only a user's write is followed. What the engine itself writes of an
    /// occurrence resolves nothing.
    pub(in crate::engine) fn follow_completions<'a>(
        &self,
        tx: &Transaction<'_>,
        written: impl IntoIterator<Item = &'a InnerOp>,
        now_ms: u64,
    ) -> Result<Vec<(InnerOp, [u8; 16])>, EngineError> {
        let now = ms_to_ts(now_ms.cast_signed());
        let mut by_routine: BTreeMap<EntityRef, Vec<(Task, Task)>> = BTreeMap::new();
        for op in written {
            let InnerOp::Patch(p) = op else { continue };
            if p.target.kind() != EntityKind::Task
                || p.create
                || p.is_generated()
                || !RESOLVING.iter().any(|f| p.fields.contains_key(*f))
            {
                continue;
            }
            let Some(before) = read_task(tx, p.target.bytes())? else {
                continue;
            };
            if let Some(rid) = before.routine_id {
                let after = after_patch(&before, p, now);
                by_routine.entry(rid).or_default().push((before, after));
            }
        }
        let reader = self.device_zone();
        let mut out = Vec::new();
        for (rid, changes) in by_routine {
            let Some(routine) = read_routine(tx, rid.bytes())? else {
                continue;
            };
            if !routine.repeats_after_completion() {
                continue;
            }
            let mut places = Self::places_in(tx, &routine)?;
            let mut reopened = Vec::new();
            for (before, after) in changes {
                let Some((place, held)) = places.iter_mut().find(|(_, t)| t.id == after.id) else {
                    continue;
                };
                if resolved_at(&before, &reader).is_some() && resolved_at(&after, &reader).is_none()
                {
                    reopened.push(*place);
                }
                *held = after;
            }
            if let Some((top, next)) = places.last_key_value() {
                if reopened.contains(&(top.saturating_sub(1))) && is_untouched(tx, next.id)? {
                    out.extend(generated_tombstone(tx, next)?);
                    continue;
                }
            }
            let Some(next) = self.next_place(&routine, &places, None, now) else {
                continue;
            };
            let task = build_routine_task(&routine, &next, None, now_ms, &reader);
            let stream = domain_bytes(task.stream_id);
            match presence(tx, task.id.bytes())? {
                Presence::Held => {}
                Presence::Absent => {
                    out.extend(
                        super::super::write::as_patch(tx, &InnerOp::TaskCreate(task), &[])?
                            .map(|op| (op, stream)),
                    );
                }
                Presence::TakenBack => out.extend(Self::generated_update(tx, &task)?),
            }
        }
        Ok(out)
    }

    /// Make the occurrence `routine` is due and lacks: the first of a new
    /// one, or the next of one whose highest was resolved by a build that
    /// does not know the rule, or while the routine was paused. `from` is the
    /// earliest day it may be planned.
    pub(in crate::engine) fn fill_completion_gap(
        &self,
        tx: &Transaction<'_>,
        routine: &Routine,
        from: Option<Date>,
        now_ms: u64,
    ) -> rusqlite::Result<()> {
        let places = Self::places_in(tx, routine).map_err(to_sql)?;
        let now = ms_to_ts(now_ms.cast_signed());
        if let Some(next) = self.next_place(routine, &places, from, now) {
            let task = build_routine_task(routine, &next, None, now_ms, &self.device_zone());
            self.generate(tx, task, now_ms)?;
        }
        Ok(())
    }

    /// The parts of `view` that come from the occurrences the routine has: its
    /// streak, its open occurrence, which may be past due, and the last one
    /// when it was skipped. An occurrence `shifts` hold back is not a miss and
    /// is not next (ADR-0073 §4).
    pub(in crate::engine) fn view_completions(
        &self,
        conn: &rusqlite::Connection,
        view: &mut RoutineView,
        shifts: &[(EntityRef, Shift)],
        now: Timestamp,
    ) -> Result<(), EngineError> {
        let reader = self.device_zone();
        let routine = &view.routine;
        let excuses = routine.shift_policy.excuses_streak();
        let places = Self::places_in(conn, routine)?;
        let due = |t: &Task| {
            t.routine_occurrence
                .or_else(|| planned_civil(t).and_then(|c| routine.occurrence_instant(c, &reader)))
        };
        let held = |at: Timestamp| excuses && active_shift(shifts, at).is_some();
        let past: Vec<PastPlace> = places
            .iter()
            .filter_map(|(place, t)| {
                Some(PastPlace {
                    place: *place,
                    due: due(t)?,
                    open: resolved_at(t, &reader).is_none(),
                })
            })
            .filter(|p| !held(p.due) || routine.streak_key_seen(&OccurrenceKey::of_place(p.place)))
            .collect();
        let streak = routine.completion_streak(&past, now);
        let next = places
            .iter()
            .rev()
            .find(|(_, t)| resolved_at(t, &reader).is_none())
            .and_then(|(place, t)| {
                let plan = t.planned_at.as_ref()?;
                let at = if plan.is_all_day() {
                    routine.occurrence_instant(planned_civil(t)?, &reader)
                } else {
                    plan.resolve_in(&reader)
                }?;
                (!held(at)).then_some(DueOccurrence {
                    key: OccurrenceKey::of_place(*place),
                    at,
                })
            });
        // Only the last one resolved can be given back whole: an earlier one
        // has others after it.
        let skipped = places
            .iter()
            .rev()
            .find(|(_, t)| resolved_at(t, &reader).is_some())
            .and_then(|(place, t)| {
                let key = OccurrenceKey::of_place(*place);
                routine.is_skipped(&key).then_some(SkippedOccurrence {
                    at: due(t)?,
                    key,
                    by_shift: false,
                })
            });
        view.streak = streak;
        view.next = next;
        view.skipped = skipped.into_iter().collect();
        Ok(())
    }
}
