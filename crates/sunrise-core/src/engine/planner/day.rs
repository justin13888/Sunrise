//! What "Plan My Day" plans, and the slots a "next free slot" finds
//! (`docs/08-features/planner.md` §Plan My Day, §Placing tasks).
//!
//! Which tasks a day takes is [`sunrise_domain::to_plan`]'s answer, and where
//! each goes is [`sunrise_domain::planner::solve`]'s. This only reads the
//! vault for them.

use super::super::block::read_block;
use super::super::place::read_places;
use super::super::shift::keyed_shifts;
use super::super::task::read_task;
use super::super::{Engine, EngineError};
use super::PlanError;
use crate::queries::{DayToPlan, QueryResult, TaskToPlan};
use jiff::tz::TimeZone;
use jiff::Timestamp;
use std::collections::BTreeMap;
use sunrise_domain::planner::{solve, PlanIntent, PlanPosition, UnplacedReason, SPREAD_DAYS};
use sunrise_domain::{active_shift, expand_block, planner_day_of, to_plan, SunriseTime, Task};
use sunrise_id::EntityRef;
use sunrise_storage::Db;

/// The free slot found for each task, or why there is none.
pub(in crate::engine) type FreeSlots = BTreeMap<EntityRef, Result<SunriseTime, UnplacedReason>>;

impl Engine {
    /// `Query::DayToPlan`.
    pub(in crate::engine) fn query_day_to_plan(
        &self,
        db: &Db,
        now_ms: u64,
    ) -> Result<QueryResult, EngineError> {
        let conn = db.conn();
        let reader = self.lateness_reader(db, now_ms)?;
        let (QueryResult::Tasks(today), QueryResult::Unplanned(undated)) = (
            self.query_today(db, now_ms, &[])?,
            Self::query_unplanned(db, None, &[])?,
        ) else {
            return Err(EngineError::Invalid("Today returned no task list".into()));
        };
        let places: BTreeMap<EntityRef, String> = read_places(conn)?
            .into_iter()
            .map(|p| (p.id, p.name))
            .collect();
        let row = |task: Task, why| {
            let at = task.scheduling_constraints.iter().flat_map(|c| &c.at_place);
            let mut names: Vec<String> = at.filter_map(|id| places.get(id).cloned()).collect();
            names.sort_unstable();
            names.dedup();
            TaskToPlan {
                task,
                why,
                places: names,
            }
        };
        let shifts = keyed_shifts(conn)?;
        let shift = active_shift(&shifts, reader.now).map(|(_, s)| s);
        let set_aside = |t: &Task| {
            let (stream, due) = (t.stream_id.as_ref(), t.hard_due_at.as_ref());
            shift.is_some_and(|s| s.sets_aside(stream, &t.contexts, due, reader.now, &reader.tz))
        };
        let (mut tasks, mut paused) = (Vec::new(), Vec::new());
        for task in today {
            let why = to_plan(&task, reader.today, &reader.tz, &reader.schedule);
            if why.is_some() && !block_ahead(conn, &task, reader.now, &reader.tz)? {
                let group = if set_aside(&task) {
                    &mut paused
                } else {
                    &mut tasks
                };
                group.push(row(task, why));
            }
        }
        // Stable: within a group, by when each lands, as Today lists them.
        tasks.sort_by_key(|t| t.why);
        paused.sort_by_key(|t| t.why);
        let mut loose = Vec::with_capacity(undated.tasks.len());
        for task in undated.tasks {
            if !block_ahead(conn, &task, reader.now, &reader.tz)? {
                loose.push(row(task, None));
            }
        }
        Ok(QueryResult::DayToPlan(Box::new(DayToPlan {
            date: reader.today,
            tasks,
            paused_for: shift.filter(|_| !paused.is_empty()).map(|s| s.name.clone()),
            paused,
            undated: loose,
        })))
    }

    /// The next free slot of each of `ids` ([`PlanIntent::Spread`]): over the
    /// coming days, or from the day the first of them is planned for where
    /// that is later. A task that is gone is left out, for the caller's own
    /// check to name.
    pub(in crate::engine) fn next_free_slots(
        &self,
        db: &Db,
        ids: &[EntityRef],
        now_ms: u64,
    ) -> Result<FreeSlots, EngineError> {
        let reader = self.lateness_reader(db, now_ms)?;
        let shown = self.occurrence_view(db.conn(), now_ms)?;
        let mut tasks = Vec::with_capacity(ids.len());
        let mut from = None;
        for id in ids {
            let Some(task) = read_task(db.conn(), id.bytes())?.filter(|t| !t.deleted) else {
                continue;
            };
            let task = shown.as_shown(task);
            let planned = task.planned_at.as_ref();
            let day = planned
                .and_then(|p| planner_day_of(&reader.schedule, p, &reader.tz))
                .map_or(reader.today, |d| d.max(reader.today));
            from = Some(from.map_or(day, |f: jiff::civil::Date| f.min(day)));
            tasks.push(*id);
        }
        let Some(from) = from else {
            return Ok(FreeSlots::new());
        };
        let intent = PlanIntent::Spread { tasks, from };
        let inputs = self.plan_inputs(db, &intent, now_ms).map_err(|e| match e {
            PlanError::Engine(e) => e,
            e => EngineError::Invalid(e.to_string()),
        })?;
        let diff = solve(&inputs, &intent).map_err(|e| EngineError::Invalid(e.to_string()))?;
        let placed = diff.moves.into_iter().filter_map(|m| match m.after {
            PlanPosition::Slot { start, .. } => Some((m.item, Ok(start))),
            _ => None,
        });
        let left = diff.unplaced.into_iter().map(|u| (u.item, Err(u.reason)));
        Ok(placed.chain(left).collect())
    }
}

/// When the last block `task` is bound to ends, for a task with no time of
/// its own. A recurring block says no one end.
pub(super) fn block_end(
    conn: &rusqlite::Connection,
    task: &Task,
    tz: &TimeZone,
) -> Result<Option<Timestamp>, EngineError> {
    let mut last = None;
    for id in &task.blocks {
        let block = read_block(conn, id.bytes())?.filter(|b| !b.deleted && !b.recurs());
        last = last.max(block.and_then(|b| b.ends_at.resolve_in(tz)));
    }
    Ok(last)
}

/// Whether a block `task` is bound to has yet to end: it has its time already.
/// Of a recurring one, an occurrence in the days a spread fills.
fn block_ahead(
    conn: &rusqlite::Connection,
    task: &Task,
    now: Timestamp,
    tz: &TimeZone,
) -> Result<bool, EngineError> {
    if block_end(conn, task, tz)?.is_some_and(|end| end > now) {
        return Ok(true);
    }
    let soon = now + jiff::SignedDuration::from_hours(24 * i64::from(SPREAD_DAYS));
    for id in &task.blocks {
        let block = read_block(conn, id.bytes())?.filter(|b| !b.deleted);
        let Some(series) = block.and_then(|b| b.series()) else {
            continue;
        };
        if expand_block(&series, (now, soon), tz).is_ok_and(|all| !all.is_empty()) {
            return Ok(true);
        }
    }
    Ok(false)
}
