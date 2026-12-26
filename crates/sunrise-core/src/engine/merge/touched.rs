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
//!
//! # One row never waits on another
//!
//! A merge can leave tasks that wait on each other, or on themselves
//! (ADR-0065 D18). So what an occurrence's row depends on is only ever
//! something no other row decides: a task that waits on it counts when that
//! task is live by its own versions alone, and not when the engine took it
//! back too and something else is what keeps it. Only a user makes a task
//! wait, and that edit is such a version, so nothing a person did is missed.
//! [`refresh_named`] can then stop after one step, whatever the merged edges
//! are.

use super::{refresh_alone, to_sql};
use rusqlite::{params, Transaction};
use sunrise_id::{EntityKind, EntityRef};

/// The `fields` of a version that wrote only `deleted`: `["deleted"]`.
pub(super) const ONLY_DELETED: &[u8] = b"\x81\x67deleted";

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

/// Whether a user wrote anything of the task beside whether it is deleted.
/// The blob is [`ONLY_DELETED`], all that a deletion, a restore and an un-skip
/// write.
macro_rules! worked_on {
    ($id:literal) => {
        concat!(
            "EXISTS (SELECT 1 FROM entity_versions v
                     WHERE v.entity_id = ",
            $id,
            " AND v.origin != 'generated'
                       AND v.fields != X'816764656C65746564')"
        )
    };
}

/// Whether what deletes the task is the routine engine and no user.
macro_rules! taken_back {
    ($id:literal) => {
        concat!(
            "EXISTS (SELECT 1 FROM merge_registers r
                     WHERE r.entity_id = ",
            $id,
            " AND r.field = 'deleted' AND r.value = X'F5'
                       AND r.origin = 'generated')"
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
            "
                       AND (",
            worked_on!("w.id"),
            " OR NOT ",
            taken_back!("w.id"),
            ")))"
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

/// The SQL predicate, over `tasks`, of an occurrence a skip takes back: one
/// that is [`UNTOUCHED`], or would be but for a user having deleted it or
/// given it back. Nothing of anyone's is lost with it.
pub(in crate::engine) const SKIPPABLE: &str = concat!(
    "EXISTS (SELECT 1 FROM entity_versions v WHERE v.entity_id = tasks.id)
               AND NOT ",
    worked_on!("tasks.id"),
    "
               AND NOT ",
    referred!("tasks.id")
);

/// The SQL predicate, over `tasks`, of a task the engine took back:
/// `merge::project` reads it as deleted only while nothing keeps it.
pub(in crate::engine) const TAKEN_BACK: &str = taken_back!("tasks.id");

/// Whether what deletes task `id` is the routine engine taking an occurrence
/// back, and no user.
pub(super) fn generated_tombstone(tx: &Transaction<'_>, id: &[u8; 16]) -> rusqlite::Result<bool> {
    tx.query_row(
        concat!("SELECT ", taken_back!("?1")),
        params![&id[..]],
        |r| r.get(0),
    )
}

/// Whether task `id` stands although the engine took it back: a user worked
/// on it, or something refers to it.
///
/// A user's bare deletion or restore does not count here. Made without
/// knowledge of the tombstone it wins the `deleted` register, which is then
/// not the engine's; otherwise the tombstone is a skip made after it.
pub(super) fn stands(tx: &Transaction<'_>, id: &[u8; 16]) -> rusqlite::Result<bool> {
    tx.query_row(
        concat!("SELECT ", worked_on!("?1"), " OR ", referred!("?1")),
        params![&id[..]],
        |r| r.get(0),
    )
}

/// Project again each of `tasks` that the engine took back: something that
/// refers to it, or did, has just been written.
///
/// Each is projected alone, and hands on none of the tasks it names: whether
/// such a task is there decides nothing about another (the module docs).
pub(in crate::engine) fn refresh_named(
    tx: &Transaction<'_>,
    tasks: impl IntoIterator<Item = EntityRef>,
) -> rusqlite::Result<()> {
    for task in tasks {
        if task.kind() == EntityKind::Task && generated_tombstone(tx, task.bytes())? {
            refresh_alone(tx, task).map_err(to_sql)?;
        }
    }
    Ok(())
}
