//! What a task waits on, answered for a reader (#1477): which tasks have an
//! open blocker, one task's blockers, and which tasks it could be made to
//! wait on.
//!
//! Whether a blocker is still open is decided here and nowhere else. A client
//! that reads `Task.blocked_by` sees which edges were written, not which of
//! them still hold the task back: a done, cancelled or deleted blocker does
//! not, and neither does an edge the cycle rule leaves out
//! ([`resolved_dependencies`]).

use super::ids::require_kind;
use super::task::{actionable_scan, read_task, resolved_dependencies};
use super::{Engine, EngineError};
use crate::commands::CommandResult;
use crate::queries::{BlockerChoice, BlockerRow, QueryResult};
use std::collections::BTreeSet;
use sunrise_domain::{blocker_is_open, TaskPatch};
use sunrise_id::{EntityKind, EntityRef};
use sunrise_storage::Db;

impl Engine {
    /// `Command::SetBlocker`: one edge of `id`'s `blocked_by`, over the set
    /// as it is stored now.
    pub(super) fn set_blocker(
        &self,
        db: &mut Db,
        id: EntityRef,
        blocker: EntityRef,
        waits: bool,
    ) -> Result<CommandResult, EngineError> {
        require_kind(id, EntityKind::Task)?;
        require_kind(blocker, EntityKind::Task)?;
        let mut held = read_task(db.conn(), id.bytes())?
            .ok_or_else(|| EngineError::NotFound(format!("task {id}")))?
            .blocked_by;
        if waits {
            held.insert(blocker);
        } else {
            held.remove(&blocker);
        }
        let patch = TaskPatch {
            blocked_by: Some(held.into_iter().collect()),
            ..TaskPatch::default()
        };
        self.update_task(db, id, patch)
    }

    /// `Query::Blocked`: every open task with at least one open blocker.
    pub(super) fn query_blocked(db: &Db) -> Result<QueryResult, EngineError> {
        let ids = actionable_scan(db.conn(), None, u32::MAX, false)?
            .into_iter()
            .filter(|(_, open, _)| *open > 0)
            .map(|(id, _, _)| EntityRef::new(EntityKind::Task, id))
            .collect();
        Ok(QueryResult::Blocked(ids))
    }

    /// `Query::Blockers`: every task `id` was told to wait on, open ones
    /// first, then by title.
    pub(super) fn query_blockers(db: &Db, id: EntityRef) -> Result<QueryResult, EngineError> {
        require_kind(id, EntityKind::Task)?;
        let conn = db.conn();
        let task = read_task(conn, id.bytes())?
            .ok_or_else(|| EngineError::NotFound(format!("task {id}")))?;
        let graph = resolved_dependencies(conn)?.0;
        let held = graph.blockers_of(&id);
        let mut rows = Vec::with_capacity(task.blocked_by.len());
        for blocker in &task.blocked_by {
            let read = read_task(conn, blocker.bytes())?;
            // One this replica has not received counts as open, as
            // `actionable_scan` counts it: its op may still be on the way.
            let open = held.contains(blocker)
                && read
                    .as_ref()
                    .is_none_or(|b| blocker_is_open(&b.state, b.deleted));
            rows.push(BlockerRow {
                task: *blocker,
                title: read.filter(|b| !b.deleted).map(|b| b.title),
                open,
            });
        }
        rows.sort_by(|a, b| {
            b.open
                .cmp(&a.open)
                .then_with(|| a.title.cmp(&b.title))
                .then_with(|| a.task.cmp(&b.task))
        });
        Ok(QueryResult::Blockers(rows))
    }

    /// `Query::BlockerChoices`: the open tasks `text` finds that `id` does
    /// not wait on yet, and whether waiting on each would close a cycle.
    pub(super) fn query_blocker_choices(
        &self,
        db: &Db,
        id: EntityRef,
        text: &str,
        limit: u32,
    ) -> Result<QueryResult, EngineError> {
        require_kind(id, EntityKind::Task)?;
        let conn = db.conn();
        let task = read_task(conn, id.bytes())?
            .ok_or_else(|| EngineError::NotFound(format!("task {id}")))?;
        // Room for the hits left out below: the task itself, what it already
        // waits on, and the closed ones, which search lists after the open.
        let wanted = usize::try_from(limit).unwrap_or(usize::MAX);
        let found = if text.trim().is_empty() {
            recent_open(conn, limit.saturating_add(17))?
        } else {
            match self.query_search(db, text, limit.saturating_mul(2).saturating_add(17), true)? {
                QueryResult::Tasks(tasks) => tasks,
                _ => return Err(EngineError::Invalid("search returned no task list".into())),
            }
        };
        let graph = resolved_dependencies(conn)?.0;
        let rows = found
            .into_iter()
            .filter(|t| t.id != id && t.is_open() && !task.blocked_by.contains(&t.id))
            .take(wanted)
            .map(|t| BlockerChoice {
                cycles: graph.would_cycle(id, &BTreeSet::from([t.id])),
                task: t.id,
                title: t.title,
            })
            .collect();
        Ok(QueryResult::BlockerChoices(rows))
    }
}

/// The open tasks touched last, newest first: what the choices are before
/// anything is typed.
fn recent_open(
    conn: &rusqlite::Connection,
    limit: u32,
) -> Result<Vec<sunrise_domain::Task>, EngineError> {
    let mut stmt = conn.prepare(
        "SELECT id FROM tasks
         WHERE deleted = 0 AND archived = 0 AND state NOT IN ('done', 'cancelled')
         ORDER BY updated_at_ms DESC, id ASC LIMIT ?",
    )?;
    let ids = stmt
        .query_map([limit], |r| r.get::<_, Vec<u8>>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::with_capacity(ids.len());
    for raw in ids {
        out.extend(read_task(conn, &super::ids::blob16(&raw))?);
    }
    Ok(out)
}
