//! What a routine's catch-up policy makes of its past open occurrences when a
//! view reads them. Nothing is written.

use super::super::ids::ms_to_ts;
use super::super::task::read_task;
use super::super::{Engine, EngineError};
use super::occurrences::UNTOUCHED;
use super::rows::read_routine;
use crate::queries::QueryResult;
use jiff::Timestamp;
use rusqlite::params;
use std::collections::BTreeMap;
use sunrise_domain::time::PREFILTER_SLACK_MS;
use sunrise_domain::{catchup_title, catchup_view, CatchupView, Task};
use sunrise_id::EntityRef;
use sunrise_storage::Db;

impl Engine {
    /// The catch-up policy's read-time view of every routine's past open
    /// occurrences at `now_ms`, for a reader in this device's zone
    /// (§Catch-up for occurrences already materialized). An occurrence is
    /// past once its plan plus the routine's grace window is before now, and
    /// open while it is untouched and not started, done or cancelled: one
    /// the user edits, completes or drops leaves the view by the same
    /// predicate. Writes nothing.
    pub(in crate::engine) fn catchup_now(
        &self,
        conn: &rusqlite::Connection,
        now_ms: u64,
    ) -> Result<CatchupView, EngineError> {
        let reader = self.device_zone();
        let now = ms_to_ts(i64::try_from(now_ms).unwrap_or(i64::MAX));
        let sql = format!(
            "SELECT id, routine_id FROM tasks
             WHERE routine_id IS NOT NULL AND deleted = 0 AND archived = 0
               AND state NOT IN ('in_progress', 'done', 'cancelled')
               AND planned_at_ms IS NOT NULL AND planned_at_ms <= ?
               AND {UNTOUCHED}
             ORDER BY routine_id, id"
        );
        // The index key prefilters, widened (time.md §2 rule 2); whether an
        // occurrence is past is decided on its resolved plan below.
        let ceiling = i64::try_from(now_ms)
            .unwrap_or(i64::MAX)
            .saturating_add(PREFILTER_SLACK_MS);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![ceiling], |r| {
                Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        let mut by_routine: BTreeMap<[u8; 16], Vec<[u8; 16]>> = BTreeMap::new();
        for (task, rid) in rows {
            by_routine
                .entry(super::super::ids::blob16(&rid))
                .or_default()
                .push(super::super::ids::blob16(&task));
        }
        let mut view = CatchupView::default();
        for (rid, tasks) in by_routine {
            let Some(routine) = read_routine(conn, &rid)? else {
                continue;
            };
            let grace = jiff::SignedDuration::from_secs(
                i64::try_from(routine.grace_window_seconds()).unwrap_or(i64::MAX),
            );
            let mut past: Vec<(Timestamp, EntityRef)> = Vec::new();
            for raw in tasks {
                let Some(t) = read_task(conn, &raw)? else {
                    continue;
                };
                let Some(at) = t.planned_at.as_ref().and_then(|p| p.resolve_in(&reader)) else {
                    continue;
                };
                if at.checked_add(grace).is_ok_and(|end| end < now) {
                    past.push((at, t.id));
                }
            }
            past.sort();
            let ids: Vec<EntityRef> = past.into_iter().map(|(_, id)| id).collect();
            view.extend(catchup_view(&routine.catchup_policy, &ids));
        }
        Ok(view)
    }

    /// `Query::LapsedOccurrences`: every occurrence the catch-up policy
    /// lapses at `now_ms`, in the order Today lands them.
    pub(in crate::engine) fn query_lapsed_occurrences(
        &self,
        db: &Db,
        now_ms: u64,
    ) -> Result<QueryResult, EngineError> {
        let view = self.catchup_now(db.conn(), now_ms)?;
        let mut out = Vec::with_capacity(view.lapsed.len());
        for id in &view.lapsed {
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

    /// Apply the catch-up view at `now_ms` to a list of `tasks` a view shows
    /// ([`Self::catchup_now`]): a lapsed occurrence is left out, and the one
    /// a `merge` policy shows for several is titled for all of them. A list
    /// with no routine occurrence in it is left as it is, without a read.
    pub(in crate::engine) fn apply_catchup(
        &self,
        conn: &rusqlite::Connection,
        tasks: &mut Vec<Task>,
        now_ms: u64,
    ) -> Result<(), EngineError> {
        if !tasks.iter().any(|t| t.routine_id.is_some()) {
            return Ok(());
        }
        let view = self.catchup_now(conn, now_ms)?;
        tasks.retain(|t| !view.lapsed.contains(&t.id));
        for t in tasks.iter_mut() {
            if let Some(n) = view.merged.get(&t.id) {
                t.title = catchup_title(&t.title, *n);
            }
        }
        Ok(())
    }
}
