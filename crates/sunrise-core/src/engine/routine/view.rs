//! What a view reads of a routine and of the occurrences it already has.
//! Nothing here is written.
//!
//! An occurrence nobody touched is shown as its routine would make it now:
//! hidden or planned elsewhere while a context shift covers it (ADR-0073 §4),
//! and past, as the catch-up policy shows it
//! (`docs/02-domain/routines-and-recurrence.md` §Catch-up). One the user
//! touched is theirs, and is shown as it is.

use super::super::day_schedule::schedule_in;
use super::super::ids::{blob16, ms_to_ts};
use super::super::merge::UNTOUCHED;
use super::super::shift::keyed_shifts;
use super::super::task::read_task;
use super::super::task::ref_of;
use super::super::{Engine, EngineError};
use super::occurrences::{hard_violated, planned_civil};
use super::rows::{read_routine, read_routines};
use super::settle::{occurrence_of_task, Changed};
use crate::queries::QueryResult;
use jiff::Timestamp;
use rusqlite::params;
use std::collections::{BTreeMap, BTreeSet};
use sunrise_domain::{
    catchup_title, catchup_view, deadline_at, CatchupView, DaySchedule, Occurrence, OccurrenceKey,
    Routine, RoutineView, Shift, ShiftEffect, ShiftPolicy, Task,
};
use sunrise_id::{EntityKind, EntityRef};
use sunrise_storage::Db;

/// How the routines show the occurrences they already have.
#[derive(Debug, Default)]
pub(in crate::engine) struct OccurrenceView {
    /// What the catch-up policies lapse, and merge.
    catchup: CatchupView,
    /// Held back by a context shift, under a `pause` or `skip` policy.
    held: BTreeSet<EntityRef>,
    /// Shown elsewhere than it is stored: planned where a shift re-anchors
    /// it, or back where the routine has it once none does.
    moved: BTreeMap<EntityRef, Task>,
}

impl OccurrenceView {
    /// Whether a view leaves `task` out.
    pub(in crate::engine) fn hides(&self, task: &EntityRef) -> bool {
        self.held.contains(task) || self.catchup.lapsed.contains(task)
    }

    /// The occurrences shown elsewhere than they are stored.
    pub(in crate::engine) fn moved(&self) -> impl Iterator<Item = EntityRef> + '_ {
        self.moved.keys().copied()
    }

    /// `task` with the plan and deadlines a view shows it at.
    pub(in crate::engine) fn as_shown(&self, task: Task) -> Task {
        self.moved.get(&task.id).cloned().unwrap_or(task)
    }

    /// `tasks` as a view shows them.
    pub(in crate::engine) fn apply(&self, tasks: &mut Vec<Task>) {
        tasks.retain(|t| !self.hides(&t.id));
        for t in tasks.iter_mut() {
            if let Some(as_shown) = self.moved.get(&t.id) {
                t.clone_from(as_shown);
            }
            if let Some(n) = self.catchup.merged.get(&t.id) {
                t.title = catchup_title(&t.title, *n);
            }
        }
    }
}

impl Engine {
    /// `routine` as a view reads it at `now_ms`: its streak, its next
    /// occurrence and the skipped ones ahead ([`Routine::view`]). For one that
    /// repeats after completion they come from the occurrences it has.
    ///
    /// `shifts` are the vault's live shifts ([`keyed_shifts`]).
    pub(in crate::engine) fn view_routine(
        &self,
        conn: &rusqlite::Connection,
        routine: Routine,
        shifts: &[(EntityRef, Shift)],
        now_ms: u64,
    ) -> Result<RoutineView, EngineError> {
        let now = ms_to_ts(i64::try_from(now_ms).unwrap_or(i64::MAX));
        let mut view = routine.view(now, &self.device_zone(), shifts);
        if view.repeats_after_completion() {
            self.view_completions(conn, &mut view, shifts, now)?;
        }
        Ok(view)
    }

    /// Every routine as a view reads it at `now_ms`.
    pub(in crate::engine) fn view_routines(
        &self,
        conn: &rusqlite::Connection,
        now_ms: u64,
    ) -> Result<Vec<RoutineView>, EngineError> {
        let shifts = keyed_shifts(conn)?;
        read_routines(conn)?
            .into_iter()
            .map(|r| self.view_routine(conn, r, &shifts, now_ms))
            .collect()
    }

    /// How the routines show the untouched occurrences they have, at
    /// `now_ms`, for a reader in this device's zone. An occurrence is past
    /// once its plan plus the routine's grace window is before now, or, for a
    /// whole day, once its planner day has ended; one the
    /// user edits, starts, completes or drops leaves the view by the same
    /// predicate, and one with a hard deadline is never lapsed or merged,
    /// unless it came due while the routine was paused.
    pub(in crate::engine) fn occurrence_view(
        &self,
        conn: &rusqlite::Connection,
        now_ms: u64,
    ) -> Result<OccurrenceView, EngineError> {
        let shifts = keyed_shifts(conn)?;
        let sql = format!(
            "SELECT tasks.id, tasks.routine_id FROM tasks
             JOIN routines ON routines.id = tasks.routine_id
             WHERE tasks.deleted = 0 AND tasks.archived = 0
               AND tasks.state NOT IN ('in_progress', 'done', 'cancelled')
               AND tasks.planned_at_ms IS NOT NULL
               AND (?1 OR routines.shift_policy = 'shift_tz' OR tasks.planned_at_ms <= ?2)
               AND {UNTOUCHED}
             ORDER BY tasks.routine_id, tasks.id"
        );
        // The index key prefilters, widened (time.md §2 rule 2); whether an
        // occurrence is past is decided on its resolved plan.
        let ceiling = i64::try_from(now_ms)
            .unwrap_or(i64::MAX)
            .saturating_add(sunrise_domain::time::PREFILTER_SLACK_MS);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![!shifts.is_empty(), ceiling], |r| {
                Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        let mut by_routine: BTreeMap<[u8; 16], Vec<EntityRef>> = BTreeMap::new();
        for (task, rid) in rows {
            by_routine
                .entry(blob16(&rid))
                .or_default()
                .push(ref_of(EntityKind::Task, &task));
        }
        let mut view = OccurrenceView::default();
        if by_routine.is_empty() {
            return Ok(view);
        }
        let days = schedule_in(conn)?;
        for (rid, ids) in by_routine {
            if let Some(routine) = read_routine(conn, &rid)? {
                self.show_occurrences(conn, &routine, &ids, (&shifts, &days), now_ms, &mut view)?;
            }
        }
        Ok(view)
    }

    /// Add to `view` how `routine` shows its untouched open occurrences
    /// `ids`, under the vault's `shifts` and planner `days`.
    fn show_occurrences(
        &self,
        conn: &rusqlite::Connection,
        routine: &Routine,
        ids: &[EntityRef],
        (shifts, days): (&[(EntityRef, Shift)], &DaySchedule),
        now_ms: u64,
        view: &mut OccurrenceView,
    ) -> Result<(), EngineError> {
        let reader = self.device_zone();
        let now = ms_to_ts(i64::try_from(now_ms).unwrap_or(i64::MAX));
        let grace = jiff::SignedDuration::from_secs(
            i64::try_from(routine.grace_window_seconds()).unwrap_or(i64::MAX),
        );
        // The open occurrence of a routine that repeats after completion is
        // never a backlog (ADR-0082 §8).
        let places: BTreeSet<EntityRef> = if routine.repeats_after_completion() {
            Self::places_in(conn, routine)?
                .into_values()
                .map(|t| t.id)
                .collect()
        } else {
            BTreeSet::new()
        };
        // What came due while the routine was paused was not missed.
        let paused = if routine.paused {
            Some(Changed::read(conn, routine.id, now)?.pause)
        } else {
            None
        };
        let due_in_pause = |t: &Task| {
            paused.is_some_and(|since| {
                occurrence_of_task(t, routine, &reader)
                    .is_some_and(|o| o.at > since && routine.is_paused_at(&o, &reader))
            })
        };
        let shifted = !shifts.is_empty() || routine.shift_policy == ShiftPolicy::ShiftTz;
        let mut past: Vec<(Timestamp, EntityRef)> = Vec::new();
        for id in ids {
            let Some(mut t) = read_task(conn, id.bytes())? else {
                continue;
            };
            if shifted {
                match shown_under_shifts(&t, routine, &reader, shifts) {
                    Shown::AsStored => {}
                    Shown::Held => {
                        view.held.insert(t.id);
                        continue;
                    }
                    Shown::Moved(as_shown) => {
                        t = *as_shown;
                        view.moved.insert(t.id, t.clone());
                    }
                }
            }
            let late = t.hard_due_at.is_some() && !due_in_pause(&t);
            if late || places.contains(&t.id) {
                continue;
            }
            let Some(plan) = &t.planned_at else {
                continue;
            };
            let Some(at) = plan.resolve_in(&reader) else {
                continue;
            };
            let over = if plan.is_all_day() {
                deadline_at(days, plan, &reader).is_some_and(|end| end <= now)
            } else {
                at.checked_add(grace).is_ok_and(|end| end < now)
            };
            if over {
                past.push((at, t.id));
            }
        }
        past.sort();
        let past: Vec<EntityRef> = past.into_iter().map(|(_, id)| id).collect();
        view.catchup
            .extend(catchup_view(&routine.catchup_policy, &past));
        Ok(())
    }

    /// `Query::LapsedOccurrences`: every occurrence the catch-up policy
    /// lapses at `now_ms`, in the order Today lands them.
    pub(in crate::engine) fn query_lapsed_occurrences(
        &self,
        db: &Db,
        now_ms: u64,
    ) -> Result<QueryResult, EngineError> {
        let view = self.occurrence_view(db.conn(), now_ms)?;
        let mut out = Vec::with_capacity(view.catchup.lapsed.len());
        for id in &view.catchup.lapsed {
            if let Some(t) = read_task(db.conn(), id.bytes())? {
                out.push(t);
            }
        }
        super::super::query::sort_by_landing(
            &mut out,
            &self.device_zone(),
            super::super::query::Unlanded::Last,
        );
        Ok(QueryResult::Tasks(out))
    }

    /// Show a list of `tasks` as the routines show their occurrences at
    /// `now_ms` ([`Self::occurrence_view`]). A list with no routine occurrence
    /// in it is left as it is, without a read.
    pub(in crate::engine) fn show_as_routines_do(
        &self,
        conn: &rusqlite::Connection,
        tasks: &mut Vec<Task>,
        now_ms: u64,
    ) -> Result<(), EngineError> {
        if tasks.iter().any(|t| t.routine_id.is_some()) {
            self.occurrence_view(conn, now_ms)?.apply(tasks);
        }
        Ok(())
    }

    pub(in crate::engine) fn query_routines(&self, db: &Db) -> Result<QueryResult, EngineError> {
        Ok(QueryResult::Routines(
            self.view_routines(db.conn(), self.clock.now_ms())?,
        ))
    }
}

/// How a view shows one untouched occurrence under the vault's shifts.
enum Shown {
    AsStored,
    Held,
    Moved(Box<Task>),
}

/// How a view shows `task`, an untouched occurrence of `routine`, under
/// `shifts`. Its stored plan names its intended wall-clock start whichever
/// zone it was planned in, so the shifts in force now are asked again of that.
fn shown_under_shifts(
    task: &Task,
    routine: &Routine,
    reader: &jiff::tz::TimeZone,
    shifts: &[(EntityRef, Shift)],
) -> Shown {
    let Some(civil) = planned_civil(task) else {
        return Shown::AsStored;
    };
    let Some(at) = routine.occurrence_instant(civil, reader) else {
        return Shown::AsStored;
    };
    let occurrence = Occurrence {
        // The effect depends on when it falls, not on what it is called.
        key: OccurrenceKey::from(String::new()),
        civil,
        at,
    };
    match routine.under_shifts(occurrence, shifts, &routine.shift_policy) {
        ShiftEffect::Held | ShiftEffect::Skipped(_) => Shown::Held,
        ShiftEffect::Planned(o) if task.planned_at.as_ref() == Some(&o.planned_at) => {
            Shown::AsStored
        }
        ShiftEffect::Planned(o) => {
            let mut t = task.clone();
            (t.target_at, t.hard_due_at) = routine.deadlines_of(civil, &o.planned_at);
            t.planned_at = Some(o.planned_at);
            t.hard_constraint_violated = hard_violated(&t, reader);
            Shown::Moved(Box::new(t))
        }
    }
}
