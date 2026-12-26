//! Whether anybody has touched a routine occurrence, and what the merged
//! state makes of one the routine engine took back.
//!
//! The engine takes an occurrence back with a generated tombstone
//! (`Engine::rework_occurrences`), and a person elsewhere may be working on it
//! at that moment. What a person did wins (ADR-0082 §9): a generated tombstone
//! holds only while the occurrence is untouched, which [`stands`] reads off
//! the merged state each time a task is projected. No replica writes
//! anything for it, so none has to notice first, and every replica that
//! holds the same ops shows the same row. A tombstone a person made is not
//! asked: it stands.
//!
//! An edit is a version of the task, so folding it projects the task again.
//! What refers to the task from outside is not, so each writer of such a row
//! hands the tasks it names, or named, to [`refresh_named`].

use super::project::generated_tombstone;
use super::{refresh, to_sql};
use rusqlite::{params, Transaction};
use sunrise_id::{EntityKind, EntityRef};

macro_rules! edited {
    ($id:literal) => {
        concat!(
            "EXISTS (SELECT 1 FROM entity_versions v
                     WHERE v.entity_id = ",
            $id,
            " AND v.origin != 'generated')"
        )
    };
}

macro_rules! unedited {
    ($id:literal) => {
        concat!(
            "EXISTS (SELECT 1 FROM entity_versions v
                     WHERE v.entity_id = ",
            $id,
            ")
               AND NOT ",
            edited!($id)
        )
    };
}

macro_rules! referred {
    ($id:literal) => {
        concat!(
            "(EXISTS (SELECT 1 FROM attachments a
                     WHERE a.parent_kind = 'task' AND a.parent_id = ",
            $id,
            " AND a.deleted = 0)
               OR EXISTS (SELECT 1 FROM block_tasks b
                     JOIN blocks ON blocks.id = b.block_id AND blocks.deleted = 0
                     WHERE b.task_id = ",
            $id,
            ")
               OR EXISTS (SELECT 1 FROM focus_sessions f
                     WHERE f.task_id = ",
            $id,
            ")
               OR EXISTS (SELECT 1 FROM task_blockers d
                     JOIN tasks w ON w.id = d.task_id AND w.deleted = 0
                     WHERE d.blocker_id = ",
            $id,
            "))"
        )
    };
}

/// The SQL predicate, over `tasks`, of an occurrence no user has edited:
/// every version of it is the routine engine's own (`"origin": "generated"`),
/// its generation and any propagation or re-plan since (#331). A task with no
/// version row is not known to be unedited, so it is treated as edited.
pub(in crate::engine) const UNEDITED: &str = unedited!("tasks.id");

/// The SQL predicate, over `tasks`, of an untouched occurrence: [`UNEDITED`],
/// and nothing refers to it. An attachment, a block, a focus session and a
/// task it blocks all name the task from outside and write no version of it,
/// so the versions alone would call it untouched and lose what they hold.
pub(in crate::engine) const UNTOUCHED: &str = concat!(
    unedited!("tasks.id"),
    "
               AND NOT ",
    referred!("tasks.id")
);

/// Whether task `id` stands although the engine took it back: a user wrote a
/// version of it, or something refers to it.
pub(super) fn stands(tx: &Transaction<'_>, id: &[u8; 16]) -> rusqlite::Result<bool> {
    tx.query_row(
        concat!("SELECT ", edited!("?1"), " OR ", referred!("?1")),
        params![&id[..]],
        |r| r.get(0),
    )
}

/// Project again each of `tasks` that the engine took back: something that
/// refers to it, or did, has just been written.
///
/// It ends: a task it changes is one no user has written, so it waits on no
/// other task and hands none on.
pub(in crate::engine) fn refresh_named(
    tx: &Transaction<'_>,
    tasks: impl IntoIterator<Item = EntityRef>,
) -> rusqlite::Result<()> {
    for task in tasks {
        if task.kind() == EntityKind::Task && generated_tombstone(tx, task.bytes())? {
            refresh(tx, task).map_err(to_sql)?;
        }
    }
    Ok(())
}
