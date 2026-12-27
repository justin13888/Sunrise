//! The rows an inverse is read from: which of them a command needs, and their
//! read from the vault before it is applied.

use std::collections::BTreeMap;

use sunrise_core::{Command, Core, CoreError, Query, QueryResult};
use sunrise_domain::{Context, Routine, Stream, Task};
use sunrise_id::EntityRef;

#[cfg(doc)]
use crate::undo::invert;
use crate::undo::EntityLookup;

/// The rows an inverse command is read from, fetched from the vault.
///
/// Only what the batch actually needs: a task edit costs one `EntityById`, and
/// nothing else is read at all.
#[derive(Debug, Default)]
pub struct VaultRows {
    tasks: BTreeMap<EntityRef, Task>,
    saved_views: BTreeMap<EntityRef, sunrise_domain::SavedView>,
    places: BTreeMap<EntityRef, sunrise_domain::Place>,
    shifts: BTreeMap<EntityRef, sunrise_domain::Shift>,
    streams: BTreeMap<EntityRef, Stream>,
    contexts: BTreeMap<EntityRef, Context>,
    routines: BTreeMap<EntityRef, Routine>,
}

impl EntityLookup for VaultRows {
    fn task(&self, id: EntityRef) -> Option<&Task> {
        self.tasks.get(&id)
    }
    fn stream(&self, id: EntityRef) -> Option<&Stream> {
        self.streams.get(&id)
    }
    fn context(&self, id: EntityRef) -> Option<&Context> {
        self.contexts.get(&id)
    }
    fn routine(&self, id: EntityRef) -> Option<&Routine> {
        self.routines.get(&id)
    }
    fn saved_view(&self, id: EntityRef) -> Option<&sunrise_domain::SavedView> {
        self.saved_views.get(&id)
    }
    fn place(&self, id: EntityRef) -> Option<&sunrise_domain::Place> {
        self.places.get(&id)
    }
    fn shift(&self, id: EntityRef) -> Option<&sunrise_domain::Shift> {
        self.shifts.get(&id)
    }
}

/// Which reads `cmds` will need before it is applied.
#[derive(Debug, Default, PartialEq, Eq)]
struct Wanted {
    tasks: Vec<EntityRef>,
    saved_views: Vec<EntityRef>,
    places: Vec<EntityRef>,
    shifts: Vec<EntityRef>,
    streams: Vec<EntityRef>,
    contexts: Vec<EntityRef>,
    routines: Vec<EntityRef>,
}

/// What [`invert`] will look up for `cmds`, decided without reading anything.
fn wanted(cmds: &[Command]) -> Wanted {
    let mut wanted = Wanted::default();
    for cmd in cmds {
        match cmd {
            Command::CompleteTask(id)
            | Command::DeferTaskTo { id, .. }
            | Command::UpdateTask { id, .. }
            | Command::SetBlocker { id, .. }
            | Command::PromoteToStream { id, .. } => wanted.tasks.push(*id),
            Command::BulkTasks(items) => wanted.tasks.extend(items.iter().map(|i| i.id)),
            // The triage pair inverts by each task's `triaged_at`, so it
            // reads the tasks it names like every other task write.
            Command::MoveTasks { ids, .. }
            | Command::Triage { ids, .. }
            | Command::MarkTriaged { ids }
            | Command::ReturnToInbox { ids } => {
                wanted.tasks.extend(ids.iter().copied());
            }
            Command::UpdateSavedView { id, .. } => wanted.saved_views.push(*id),
            Command::UpdatePlace { id, .. } => wanted.places.push(*id),
            Command::UpdateShift { id, .. } | Command::EndShift { id, .. } => {
                wanted.shifts.push(*id);
            }
            Command::UpdateStream { id, .. } => wanted.streams.push(*id),
            Command::UpdateContext { id, .. } => wanted.contexts.push(*id),
            Command::UpdateRoutine { id, .. }
            | Command::SkipRoutineOccurrence { id, .. }
            | Command::UnskipRoutineOccurrence { id, .. } => wanted.routines.push(*id),
            // Everything else needs no rows read: a delete and a restore
            // invert into each other by id alone, and the rest has no
            // inverse and reaches `invert` as a refusal.
            _ => {}
        }
    }
    wanted
}

/// Read exactly what [`invert`] will ask for, **before** `cmds` is applied.
///
/// Once the write has landed the old values are gone, so the ordering here is
/// the whole correctness argument.
///
/// # Errors
/// Whatever the vault's reads raise.
pub async fn snapshot_for(core: &Core, cmds: &[Command]) -> Result<VaultRows, CoreError> {
    let wanted = wanted(cmds);
    let mut rows = VaultRows::default();
    for id in wanted.tasks {
        if let QueryResult::Task(t) = core.query(Query::EntityById(id)).await? {
            rows.tasks.insert(id, *t);
        }
    }
    for id in wanted.saved_views {
        if let QueryResult::SavedViews(mut v) = core.query(Query::EntityById(id)).await? {
            if let Some(v) = v.pop() {
                rows.saved_views.insert(id, v);
            }
        }
    }
    for id in wanted.places {
        if let QueryResult::Places(mut p) = core.query(Query::EntityById(id)).await? {
            if let Some(p) = p.pop() {
                rows.places.insert(id, p);
            }
        }
    }
    for id in wanted.shifts {
        if let QueryResult::Shifts(mut s) = core.query(Query::EntityById(id)).await? {
            if let Some(s) = s.pop() {
                rows.shifts.insert(id, s);
            }
        }
    }
    for id in wanted.routines {
        if let QueryResult::Routine(r) = core.query(Query::EntityById(id)).await? {
            rows.routines.insert(id, r.routine);
        }
    }
    for id in wanted.streams {
        if let QueryResult::Stream(s) = core.query(Query::EntityById(id)).await? {
            rows.streams.insert(id, *s);
        }
    }
    for id in wanted.contexts {
        if let QueryResult::Context(c) = core.query(Query::EntityById(id)).await? {
            rows.contexts.insert(id, *c);
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_id::EntityKind;

    fn id(n: u8) -> EntityRef {
        EntityRef::new(EntityKind::Task, [n; 16])
    }

    #[test]
    fn only_what_the_inverse_reads_is_wanted() {
        assert_eq!(
            wanted(&[Command::CompleteTask(id(1)), Command::DeleteTask(id(2))]),
            Wanted {
                tasks: vec![id(1)],
                ..Wanted::default()
            }
        );
        assert_eq!(wanted(&[Command::DeleteTask(id(2))]), Wanted::default());
        // A defer to a time of any kind reads the task it moves, as a defer
        // by span does: the inverse restores its previous `scheduled_at`.
        assert_eq!(
            wanted(&[Command::DeferTaskTo {
                id: id(3),
                to: sunrise_domain::SunriseTime::floating(
                    jiff::civil::date(2026, 6, 2).at(9, 0, 0, 0)
                ),
            }]),
            Wanted {
                tasks: vec![id(3)],
                ..Wanted::default()
            }
        );
    }

    /// The triage pair inverts by reading each task's `triaged_at`, so both
    /// read the tasks they name.
    #[test]
    fn a_triage_and_its_undo_read_the_tasks_they_name() {
        for cmd in [
            Command::MarkTriaged {
                ids: vec![id(1), id(2)],
            },
            Command::ReturnToInbox {
                ids: vec![id(1), id(2)],
            },
        ] {
            assert_eq!(
                wanted(&[cmd]),
                Wanted {
                    tasks: vec![id(1), id(2)],
                    ..Wanted::default()
                }
            );
        }
    }
}
