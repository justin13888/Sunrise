//! The occurrences of a routine that already exist as tasks: which of them
//! the routine engine may still rewrite or take back, and the writes that do.
//!
//! Two predicates decide it (`docs/02-domain/routines-and-recurrence.md`
//! §Untouched occurrences):
//!
//! - [`UNEDITED`]: no user wrote the task. A template edit reaches it.
//! - [`UNTOUCHED`]: no user wrote it, and nothing refers to it from outside:
//!   no attachment, block, focus session or dependency names it. Only such an
//!   occurrence is taken back by a skip, a rule change or the routine's end,
//!   moved by a zone change, or hidden by the catch-up policy.
//!
//! What the engine took back it may give again: [`Presence::TakenBack`] tells
//! its own tombstone from one a user made, which it never undoes.

use super::super::ids::{blob16, domain_bytes};
use super::super::merge::to_sql;
use super::super::task::read_task;
use super::super::write::PatchBuilder;
use super::super::{Engine, EngineError};
use crate::inner_op::{InnerOp, PatchPayload};
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use jiff::Timestamp;
use rusqlite::{params, OptionalExtension, Transaction};
use std::collections::BTreeSet;
use sunrise_domain::{OccurrenceKey, Routine, ShiftedOccurrence, SunriseTime, Task};
use sunrise_id::EntityRef;

macro_rules! unedited {
    () => {
        "EXISTS (SELECT 1 FROM entity_versions v
                     WHERE v.entity_id = tasks.id)
               AND NOT EXISTS (SELECT 1 FROM entity_versions v
                     WHERE v.entity_id = tasks.id AND v.origin != 'generated')"
    };
}

/// The SQL predicate, over `tasks`, of an occurrence no user has edited:
/// every version of it is the routine engine's own (`"origin": "generated"`),
/// its generation and any propagation or re-plan since (#331). A task with no
/// version row is not known to be unedited, so it is treated as edited.
pub(in crate::engine) const UNEDITED: &str = unedited!();

/// The SQL predicate, over `tasks`, of an untouched occurrence: [`UNEDITED`],
/// and nothing refers to it. An attachment, a block, a focus session and a
/// task it blocks all name the task from outside and write no version of it,
/// so the versions alone would call it untouched and lose what they hold.
pub(in crate::engine) const UNTOUCHED: &str = concat!(
    unedited!(),
    "
               AND NOT EXISTS (SELECT 1 FROM attachments a
                     WHERE a.parent_id = tasks.id AND a.deleted = 0)
               AND NOT EXISTS (SELECT 1 FROM block_tasks b
                     JOIN blocks ON blocks.id = b.block_id AND blocks.deleted = 0
                     WHERE b.task_id = tasks.id)
               AND NOT EXISTS (SELECT 1 FROM focus_sessions f
                     WHERE f.task_id = tasks.id)
               AND NOT EXISTS (SELECT 1 FROM task_blockers d
                     JOIN tasks w ON w.id = d.task_id AND w.deleted = 0
                     WHERE d.blocker_id = tasks.id)"
);

/// What this replica holds of an occurrence's task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::engine) enum Presence {
    /// Nothing: generation may create it.
    Absent,
    /// The task, or a tombstone a user made. Generation leaves it alone.
    Held,
    /// A tombstone the engine made. Generation may give the occurrence back.
    TakenBack,
}

/// What this replica holds of the occurrence task `id`: a row, or a create in
/// the merge state that waits for a field it lacks. A replica that holds only
/// a later edit of it (a `Patch` that overtook its create) still generates
/// the create.
pub(in crate::engine) fn presence(
    conn: &rusqlite::Connection,
    id: &[u8; 16],
) -> rusqlite::Result<Presence> {
    let row: Option<(bool, bool)> = conn
        .query_row(
            &format!("SELECT deleted, {UNEDITED} FROM tasks WHERE id = ?"),
            params![&id[..]],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((deleted, unedited)) = row {
        return Ok(if deleted && unedited {
            Presence::TakenBack
        } else {
            Presence::Held
        });
    }
    let created: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM merge_entities WHERE entity_id = ? AND created = 1)",
        params![&id[..]],
        |r| r.get(0),
    )?;
    Ok(if created {
        Presence::Held
    } else {
        Presence::Absent
    })
}

/// What an edit of a routine does to the occurrences it already has.
#[derive(Debug, Default)]
pub(in crate::engine) struct Reworked {
    /// The untouched future occurrences the edited routine no longer has.
    pub(in crate::engine) dropped: Vec<Task>,
    /// The occurrences the edit rewrites, as they will be.
    pub(in crate::engine) rewritten: Vec<Task>,
}

impl Engine {
    /// The open occurrences of routine `rid` that `predicate` holds, by id:
    /// not done, cancelled or deleted. `todo` and `in_progress` are open, and
    /// so is an unknown state (ADR-0045 §6).
    pub(in crate::engine) fn open_occurrences(
        conn: &rusqlite::Connection,
        rid: EntityRef,
        predicate: &str,
    ) -> Result<Vec<Task>, EngineError> {
        let sql = format!(
            "SELECT id FROM tasks
             WHERE routine_id = ? AND deleted = 0
               AND state NOT IN ('done', 'cancelled')
               AND {predicate}
             ORDER BY id"
        );
        let mut stmt = conn.prepare(&sql)?;
        let ids = stmt
            .query_map(params![&rid.bytes()[..]], |r| r.get::<_, Vec<u8>>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        let mut out = Vec::with_capacity(ids.len());
        for raw in ids {
            out.extend(read_task(conn, &blob16(&raw))?);
        }
        Ok(out)
    }

    /// The untouched open occurrences of routine `rid` planned after `now`:
    /// what the engine takes back when the routine stops.
    pub(in crate::engine) fn untouched_future(
        &self,
        conn: &rusqlite::Connection,
        rid: EntityRef,
        now: Timestamp,
    ) -> Result<Vec<Task>, EngineError> {
        let reader = self.device_zone();
        let mut out = Self::open_occurrences(conn, rid, UNTOUCHED)?;
        out.retain(|t| planned_after(t, now, &reader));
        Ok(out)
    }

    /// What the engine takes back of `routine` when it stops for good: its
    /// untouched future occurrences, and, of one that repeats after
    /// completion, the open one even when it is due.
    pub(in crate::engine) fn untouched_ahead(
        &self,
        conn: &rusqlite::Connection,
        routine: &Routine,
        now: Timestamp,
    ) -> Result<Vec<Task>, EngineError> {
        let mut out = self.untouched_future(conn, routine.id, now)?;
        if routine.repeats_after_completion() {
            for t in Self::places_in(conn, routine)?.into_values() {
                if !out.iter().any(|held| held.id == t.id) && is_untouched(conn, t.id)? {
                    out.push(t);
                }
            }
        }
        Ok(out)
    }

    /// What an edit that turned routine `was` into `routine` does to its
    /// occurrences.
    ///
    /// - A **rule** change (`rekeyed`: the rule, the anchor or the end) takes
    ///   back each untouched future occurrence the routine no longer has,
    ///   however far ahead it is.
    /// - A rule or a **zone** change re-plans each untouched future
    ///   occurrence that stays and is still where the routine planned it, and
    ///   the open one of a routine that repeats after completion wherever it
    ///   is.
    /// - A **template** change (`retemplated`) is written onto every unedited
    ///   open occurrence, past ones included (§Template propagation).
    pub(in crate::engine) fn rework_occurrences(
        &self,
        conn: &rusqlite::Connection,
        was: &Routine,
        routine: &Routine,
        rekeyed: bool,
        retemplated: bool,
        now: Timestamp,
    ) -> Result<Reworked, EngineError> {
        let mut out = Reworked::default();
        let replans = rekeyed || was.timezone != routine.timezone;
        if !replans && !retemplated {
            return Ok(out);
        }
        let reader = self.device_zone();
        let movable: BTreeSet<EntityRef> = if replans {
            self.untouched_future(conn, routine.id, now)?
                .into_iter()
                .map(|t| t.id)
                .collect()
        } else {
            BTreeSet::new()
        };
        // A routine that repeats after completion has one open occurrence,
        // re-planned from the day the one before it was resolved. The
        // occurrences of a rule it had before are none of its own.
        let after_completion = routine.repeats_after_completion();
        let open = if replans && after_completion {
            self.replanned_place(conn, routine)?
        } else {
            None
        };
        for t in Self::open_occurrences(conn, routine.id, UNEDITED)? {
            let mut next = t.clone();
            match &open {
                Some((open, to)) if open.id == t.id => {
                    let Some(to) = to else {
                        out.dropped.push(t);
                        continue;
                    };
                    plan_at(&mut next, to);
                }
                _ if movable.contains(&t.id) => {
                    let key = if after_completion {
                        None
                    } else {
                        occurrence_key_of_task(routine, &t)
                    };
                    if rekeyed && !key.as_ref().is_some_and(|k| routine.has_occurrence(k)) {
                        out.dropped.push(t);
                        continue;
                    }
                    if let Some(civil) = key.and_then(|k| routine.occurrence_civil(&k)) {
                        if next.planned_at == Some(was.occurrence_time(civil)) {
                            next.planned_at = Some(routine.occurrence_time(civil));
                        }
                    }
                }
                _ => {}
            }
            if retemplated {
                next = template_onto(next, routine);
            }
            if next != t {
                put_deadlines(&mut next, routine);
                next.hard_constraint_violated = hard_violated(&next, &reader);
                next.updated_at = now;
                out.rewritten.push(next);
            }
        }
        Ok(out)
    }

    /// The routine engine's own write of an occurrence `task`: the `Patch` of
    /// the fields that differ from the one it holds, marked `"origin":
    /// "generated"` so a concurrent user edit beats it and the occurrence
    /// stays unedited (ADR-0065 §3).
    pub(in crate::engine) fn generated_update(
        tx: &Transaction<'_>,
        task: &Task,
    ) -> rusqlite::Result<Option<(InnerOp, [u8; 16])>> {
        let stream = domain_bytes(task.stream_id);
        let op = InnerOp::TaskUpdate(task.clone());
        let patch = super::super::write::as_patch(tx, &op, &[]).map_err(to_sql)?;
        Ok(patch.map(|op| match op {
            InnerOp::Patch(mut p) => {
                p.origin = Some(PatchPayload::GENERATED.to_owned());
                (InnerOp::Patch(p), stream)
            }
            other => (other, stream),
        }))
    }
}

/// The tombstone of a routine occurrence the routine engine itself drops: a
/// `Patch` of `deleted` with `"origin": "generated"`, so a concurrent user
/// edit of the occurrence is never beaten by it (ADR-0065 §3).
pub(in crate::engine) fn generated_tombstone(
    tx: &Transaction<'_>,
    task: &Task,
) -> rusqlite::Result<Option<(InnerOp, [u8; 16])>> {
    let stream = domain_bytes(task.stream_id);
    Ok(PatchBuilder::new(task.id)
        .generated()
        .set("deleted", ciborium::value::Value::Bool(true))
        .build(tx)?
        .map(|op| (op, stream)))
}

/// Whether `task` is an open occurrence that is [`UNTOUCHED`].
pub(in crate::engine) fn is_untouched(
    conn: &rusqlite::Connection,
    task: EntityRef,
) -> rusqlite::Result<bool> {
    conn.query_row(
        &format!(
            "SELECT EXISTS (SELECT 1 FROM tasks
             WHERE id = ? AND deleted = 0 AND state NOT IN ('done', 'cancelled')
               AND {UNTOUCHED})"
        ),
        params![&task.bytes()[..]],
        |r| r.get(0),
    )
}

/// Whether `task` is planned after `now` for a reader in `reader`.
fn planned_after(task: &Task, now: Timestamp, reader: &TimeZone) -> bool {
    task.planned_at
        .as_ref()
        .and_then(|p| p.resolve_in(reader))
        .is_some_and(|at| at > now)
}

/// The key of the occurrence whose task is `task`, as `routine`'s rule
/// produces it: recovered from the task id ([`Routine::occurrence_key_of`]),
/// near the instant it was due at.
pub(in crate::engine) fn occurrence_key_of_task(
    routine: &Routine,
    task: &Task,
) -> Option<OccurrenceKey> {
    routine.occurrence_key_of(&task.id, task.routine_occurrence?)
}

/// Whether `task`'s plan breaks a `hard` scheduling constraint it carries,
/// for a reader in `reader` (`super::task::constraint_violations`).
pub(in crate::engine) fn hard_violated(task: &Task, reader: &TimeZone) -> bool {
    !super::super::task::constraint_violations(task, reader)
        .0
        .is_empty()
}

/// The intended wall-clock start of an occurrence nobody has moved: the wall
/// clock its plan names, in whichever zone it names it.
pub(in crate::engine) fn planned_civil(task: &Task) -> Option<DateTime> {
    match task.planned_at.as_ref()? {
        SunriseTime::Floating { civil } | SunriseTime::Zoned { civil, .. } => Some(*civil),
        _ => None,
    }
}

/// Plan `task` as the occurrence `at`.
fn plan_at(task: &mut Task, at: &ShiftedOccurrence) {
    task.planned_at = Some(at.planned_at.clone());
    task.routine_occurrence = Some(at.occurrence.at);
}

/// Give `task`, an occurrence of `routine` nobody has edited, the deadlines
/// the routine's template gives it, counted from its plan.
fn put_deadlines(task: &mut Task, routine: &Routine) {
    if let (Some(civil), Some(planned)) = (planned_civil(task), task.planned_at.as_ref()) {
        (task.target_at, task.hard_due_at) = routine.deadlines_of(civil, planned);
    }
}

/// `task` with `routine`'s template fields and constraint list written onto
/// it: what a propagation makes of an unedited occurrence, before its
/// deadlines and its hard-constraint flag are worked out again.
fn template_onto(mut task: Task, routine: &Routine) -> Task {
    let t = &routine.template;
    task.title.clone_from(&t.title);
    task.body.clone_from(&t.body);
    task.stream_id = t.stream_id;
    task.contexts = t.contexts.iter().copied().collect();
    task.priority = t.priority;
    task.energy.clone_from(&t.energy);
    task.estimated_duration_s = t.estimated_duration_s;
    task.scheduling_constraints
        .clone_from(&routine.scheduling_constraints);
    put_deadlines(&mut task, routine);
    task
}
