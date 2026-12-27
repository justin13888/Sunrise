//! The inverse table: for each command [`invert`] accepts, the command that
//! puts back what it is about to change, read off the rows before it.

#[cfg(doc)]
use super::{invert, invert_create};
use super::{EntityLookup, NotUndoable};
use sunrise_core::{BulkTaskItem, Command};
use sunrise_domain::{
    ContextPatch, Frequency, PlacePatch, Routine, RoutinePatch, RoutineScope, SavedViewPatch,
    ShiftPatch, StreamPatch, Task, TaskPatch,
};
use sunrise_id::{EntityKind, EntityRef};

/// The inverse of one command.
pub(super) fn invert_one<S: EntityLookup + ?Sized>(
    state: &S,
    cmd: &Command,
) -> Result<Command, NotUndoable> {
    match cmd {
        Command::CompleteTask(id) => Ok(Command::UpdateTask {
            id: *id,
            patch: state_of(task(state, *id)?),
        }),
        Command::DeferTaskTo { id, .. } => {
            // The date comes back; `deferred_count` is a PN-counter and keeps
            // its history on purpose.
            let prev = task(state, *id)?.planned_at.clone();
            Ok(Command::UpdateTask {
                id: *id,
                patch: TaskPatch {
                    planned_at: Some(prev),
                    ..Default::default()
                },
            })
        }
        Command::UpdateTask { id, patch } => Ok(Command::UpdateTask {
            id: *id,
            patch: inverse_task_patch(task(state, *id)?, patch),
        }),
        Command::SetBlocker { id, blocker, waits } => invert_blocker(state, *id, *blocker, *waits),
        Command::PromoteToStream { id, .. } => {
            // No stream is spelled as the legacy Inbox reference.
            let prev = sunrise_domain::stream_key(task(state, *id)?.stream_id);
            Ok(Command::PromoteToStream {
                id: *id,
                stream: prev,
            })
        }
        Command::UpdateStream { id, patch } => invert_stream_edit(state, *id, patch),
        Command::UpdateContext { id, patch } => invert_context_edit(state, *id, patch),
        // Only an edit of the routine: an edit of one occurrence is a task
        // edit the core makes, and the routine holds none of that task's
        // prior state, so it falls to the refusal below.
        Command::UpdateRoutine {
            id,
            scope: RoutineScope::All,
            patch,
        } => invert_routine_edit(state, *id, patch),
        // A skip and its undo invert into each other, unless the command
        // changes nothing: undoing a skip of what was already skipped would
        // give back an occurrence this command did not take.
        Command::SkipRoutineOccurrence { id, occurrence_key } => {
            if routine(state, *id)?.is_skipped(occurrence_key) {
                return Err(NotUndoable::Unsupported);
            }
            Ok(Command::UnskipRoutineOccurrence {
                id: *id,
                occurrence_key: occurrence_key.clone(),
            })
        }
        Command::UnskipRoutineOccurrence { id, occurrence_key } => {
            Ok(Command::SkipRoutineOccurrence {
                id: *id,
                occurrence_key: occurrence_key.clone(),
            })
        }
        // A delete is undone by a later write of `deleted = false`, which
        // brings the entity back as it was (ADR-0065 §3).
        // What a stream's deletion moves out is known only once it has been
        // applied, so the history names those items then, and the restore is
        // one of the stream with them (`Command::RestoreStream`).
        Command::DeleteTask(id)
        | Command::DeleteStream { id, .. }
        | Command::DeleteContext(id)
        | Command::DeleteRoutine(id)
        | Command::DeleteSavedView(id)
        | Command::DeletePlace(id)
        | Command::DeleteShift(id) => Ok(Command::Restore(*id)),
        // Only the whole block's: a delete of some occurrences edits the
        // series, whose prior exceptions and rule no row here holds.
        Command::DeleteBlock { id, scope } if scope.key().is_none() => Ok(Command::Restore(*id)),
        Command::MarkTriaged { ids } => invert_triage(state, ids, true),
        Command::ReturnToInbox { ids } => invert_triage(state, ids, false),
        Command::UpdateSavedView { id, patch } => invert_view_edit(state, *id, patch),
        Command::UpdatePlace { id, patch } => invert_place_edit(state, *id, patch),
        Command::UpdateShift { id, patch } => invert_shift_edit(state, *id, patch),
        Command::EndShift { id, .. } => invert_shift_end(state, *id),
        Command::Restore(id) | Command::RestoreStream { id, .. } => {
            delete_of(*id).ok_or(NotUndoable::Unsupported)
        }
        // A bulk command is undone by one bulk command, so the undo is as
        // atomic as the write: each item's inverse, in reverse.
        Command::BulkTasks(items) => {
            let mut back = Vec::with_capacity(items.len());
            for item in items.iter().rev() {
                let inverse = invert_one(state, &item.as_command())?;
                back.push(BulkTaskItem::of_command(&inverse).ok_or(NotUndoable::Unsupported)?);
            }
            Ok(Command::BulkTasks(back))
        }
        // A move is undone by putting back the keys it replaced, read off the
        // rows before it, as one bulk command when it moved more than one
        // task. An unplaced task goes back to unplaced.
        Command::MoveTasks { ids, .. } => invert_move(state, ids),
        // A triage action is undone by putting back, per task, what the
        // action is about to change, as one bulk command (ADR-0047 §4).
        Command::Triage { ids, action } => invert_triage_action(state, ids, action),
        // Creates land here too, and `Unsupported` is the right answer *from
        // here*: a create is reversible, but the entity to delete does not
        // exist until the core has minted it. See [`invert_create`], which the
        // caller reaches for once it holds the result of the write.
        _ => Err(NotUndoable::Unsupported),
    }
}

/// The one edge, so an undo leaves what another device added.
fn invert_blocker<S: EntityLookup + ?Sized>(
    state: &S,
    id: EntityRef,
    blocker: EntityRef,
    waits: bool,
) -> Result<Command, NotUndoable> {
    if task(state, id)?.blocked_by.contains(&blocker) == waits {
        return Err(NotUndoable::Unsupported);
    }
    Ok(Command::SetBlocker {
        id,
        blocker,
        waits: !waits,
    })
}

/// The inverse of a move: the keys it is about to replace, read off the rows
/// before it, as one bulk command when it moves more than one task. An
/// unplaced task goes back to unplaced.
fn invert_move<S: EntityLookup + ?Sized>(
    state: &S,
    ids: &[EntityRef],
) -> Result<Command, NotUndoable> {
    let mut back = Vec::with_capacity(ids.len());
    for id in ids {
        let t = task(state, *id)?;
        back.push(BulkTaskItem {
            id: *id,
            action: sunrise_core::BulkTaskAction::Update(Box::new(TaskPatch {
                sort_order: Some(t.sort_order.clone()),
                ..TaskPatch::default()
            })),
        });
    }
    Ok(match back.as_slice() {
        [one] => one.as_command(),
        _ => Command::BulkTasks(back),
    })
}

/// The inverse of a triage action: per task, the field the action writes,
/// as the task held it before. A Defer puts the plan back (the deferral
/// count stays: it is a counter, and a counter only grows); an Already done
/// or a Drop puts the state back, with the completion or reason it held; a
/// Keep puts the acknowledgement back, and a Never stale the flag.
fn invert_triage_action<S: EntityLookup + ?Sized>(
    state: &S,
    ids: &[EntityRef],
    action: &sunrise_domain::TriageAction,
) -> Result<Command, NotUndoable> {
    use sunrise_domain::TriageAction;
    let mut back = Vec::with_capacity(ids.len());
    for id in ids.iter().rev() {
        let t = task(state, *id)?;
        let patch = match action {
            TriageAction::Defer { .. } => TaskPatch {
                planned_at: Some(t.planned_at.clone()),
                ..TaskPatch::default()
            },
            TriageAction::AlreadyDone { .. } | TriageAction::Drop { .. } => state_of(t),
            TriageAction::Keep => TaskPatch {
                late_acknowledged_at: Some(t.late_acknowledged_at),
                ..TaskPatch::default()
            },
            TriageAction::NeverStale => TaskPatch {
                never_stale: Some(t.never_stale),
                ..TaskPatch::default()
            },
        };
        back.push(BulkTaskItem {
            id: *id,
            action: sunrise_core::BulkTaskAction::Update(Box::new(patch)),
        });
    }
    Ok(Command::BulkTasks(back))
}

/// The inverse of a saved-view edit: the fields it writes, as the view held
/// them before it.
fn invert_view_edit<S: EntityLookup + ?Sized>(
    state: &S,
    id: EntityRef,
    patch: &SavedViewPatch,
) -> Result<Command, NotUndoable> {
    let v = state.saved_view(id).ok_or(NotUndoable::Unsupported)?;
    Ok(Command::UpdateSavedView {
        id,
        patch: SavedViewPatch {
            name: patch.name.as_ref().map(|_| v.name.clone()),
            view: patch.view.as_ref().map(|_| v.view.clone()),
            filter: patch.filter.as_ref().map(|_| v.filter.clone()),
            sort: patch.sort.as_ref().map(|_| v.sort.clone()),
            sort_order: patch.sort_order.as_ref().map(|_| v.sort_order.clone()),
        },
    })
}

/// The inverse of a stream edit: the fields it writes, as the stream held
/// them before it. A reorder puts back the old key, which moves no sibling,
/// as the reorder moved none.
///
/// A stream nothing has ordered holds no key, and the core refuses to write
/// the absence of one. An edit that gives such a stream a key is refused here
/// whole, since an undo of the rest would leave the stream where it was moved.
fn invert_stream_edit<S: EntityLookup + ?Sized>(
    state: &S,
    id: EntityRef,
    patch: &StreamPatch,
) -> Result<Command, NotUndoable> {
    let s = state.stream(id).ok_or(NotUndoable::Unsupported)?;
    if patch.sort_order.is_some() && !sunrise_domain::sort_order::is_valid(&s.sort_order) {
        return Err(NotUndoable::Unsupported);
    }
    Ok(Command::UpdateStream {
        id,
        // Every field by name, so a new one is not an edit undo forgets.
        patch: StreamPatch {
            name: patch.name.as_ref().map(|_| s.name.clone()),
            description: patch.description.as_ref().map(|_| s.description.clone()),
            color: patch.color.as_ref().map(|_| s.color.clone()),
            parent_id: patch.parent_id.map(|_| s.parent_id),
            review_cadence: patch
                .review_cadence
                .as_ref()
                .map(|_| s.review_cadence.clone()),
            sort_order: patch.sort_order.as_ref().map(|_| s.sort_order.clone()),
            archived: patch.archived.map(|_| s.archived),
            paused: patch.paused.map(|_| s.paused),
            paused_until: patch.paused_until.as_ref().map(|_| s.paused_until.clone()),
            reminder_lead_s: patch.reminder_lead_s.map(|_| s.reminder_lead_s),
            icon: patch.icon.as_ref().map(|_| s.icon.clone()),
            default_context: patch.default_context.map(|_| s.default_context),
        },
    })
}

/// The inverse of a context edit: the fields it writes, as the context held
/// them before it.
fn invert_context_edit<S: EntityLookup + ?Sized>(
    state: &S,
    id: EntityRef,
    patch: &ContextPatch,
) -> Result<Command, NotUndoable> {
    let c = state.context(id).ok_or(NotUndoable::Unsupported)?;
    Ok(Command::UpdateContext {
        id,
        // Every field by name, so a new one is not an edit undo forgets.
        patch: ContextPatch {
            name: patch.name.as_ref().map(|_| c.name.clone()),
            description: patch.description.as_ref().map(|_| c.description.clone()),
            archived: patch.archived.map(|_| c.archived),
        },
    })
}

/// The inverse of an edit of a routine: the fields it writes, as the routine
/// held them before it.
///
/// A rule of the other kind ends the series and begins another no earlier
/// than today, so its inverse puts the anchor back as well. The keys the old
/// series counted and skipped stay gone: they are no field an edit can write.
fn invert_routine_edit<S: EntityLookup + ?Sized>(
    state: &S,
    id: EntityRef,
    patch: &RoutinePatch,
) -> Result<Command, NotUndoable> {
    let r = routine(state, id)?;
    // Every field by name, so a new one is not an edit undo forgets.
    let RoutinePatch {
        template,
        rrule,
        timezone,
        starts_at,
        ends_at,
        scheduling_constraints,
        catchup_policy,
        grace_window_s,
        forgiveness_enabled,
        paused,
        paused_until,
        archived,
        shift_policy,
    } = patch;
    let new_series = rrule
        .as_ref()
        .is_some_and(|to| (to.freq == Frequency::AfterCompletion) != r.repeats_after_completion());
    Ok(Command::UpdateRoutine {
        id,
        scope: RoutineScope::All,
        patch: RoutinePatch {
            template: template.as_ref().map(|_| r.template.clone()),
            rrule: rrule.as_ref().map(|_| r.rrule.clone()),
            timezone: timezone.as_ref().map(|_| r.timezone.clone()),
            starts_at: (starts_at.is_some() || new_series).then(|| r.starts_at.clone()),
            ends_at: ends_at.as_ref().map(|_| r.ends_at.clone()),
            scheduling_constraints: scheduling_constraints
                .as_ref()
                .map(|_| r.scheduling_constraints.clone()),
            catchup_policy: catchup_policy.as_ref().map(|_| r.catchup_policy.clone()),
            grace_window_s: grace_window_s.map(|_| r.grace_window_s),
            forgiveness_enabled: forgiveness_enabled.map(|_| r.forgiveness_enabled),
            paused: paused.map(|_| r.paused),
            paused_until: paused_until.as_ref().map(|_| r.paused_until.clone()),
            archived: archived.map(|_| r.archived),
            shift_policy: shift_policy.as_ref().map(|_| r.shift_policy.clone()),
        },
    })
}

/// The routine `id`, or the refusal when the client does not hold it.
fn routine<S: EntityLookup + ?Sized>(state: &S, id: EntityRef) -> Result<&Routine, NotUndoable> {
    state.routine(id).ok_or(NotUndoable::Unsupported)
}

/// The inverse of a place edit: the fields it writes, as the place held them
/// before it.
fn invert_place_edit<S: EntityLookup + ?Sized>(
    state: &S,
    id: EntityRef,
    patch: &PlacePatch,
) -> Result<Command, NotUndoable> {
    let p = state.place(id).ok_or(NotUndoable::Unsupported)?;
    Ok(Command::UpdatePlace {
        id,
        patch: PlacePatch {
            name: patch.name.as_ref().map(|_| p.name.clone()),
            lat_e7: patch.lat_e7.map(|_| p.lat_e7),
            lon_e7: patch.lon_e7.map(|_| p.lon_e7),
            radius_m: patch.radius_m.map(|_| p.radius_m),
            address_label: patch
                .address_label
                .as_ref()
                .map(|_| p.address_label.clone()),
        },
    })
}

/// The inverse of a shift edit, or of an end: the fields it writes, as the
/// shift held them before it.
fn invert_shift_edit<S: EntityLookup + ?Sized>(
    state: &S,
    id: EntityRef,
    patch: &ShiftPatch,
) -> Result<Command, NotUndoable> {
    let s = state.shift(id).ok_or(NotUndoable::Unsupported)?;
    Ok(Command::UpdateShift {
        id,
        patch: ShiftPatch {
            name: patch.name.as_ref().map(|_| s.name.clone()),
            starts_at: patch.starts_at.map(|_| s.starts_at),
            ends_at: patch.ends_at.map(|_| s.ends_at),
            zone: patch.zone.as_ref().map(|_| s.zone.clone()),
            place: patch.place.map(|_| s.place),
            primary_streams: patch
                .primary_streams
                .as_ref()
                .map(|_| s.primary_streams.clone()),
            primary_contexts: patch
                .primary_contexts
                .as_ref()
                .map(|_| s.primary_contexts.clone()),
        },
    })
}

/// The inverse of a shift's end: writing back the end the shift held before
/// it, none for a shift that ran until ended.
fn invert_shift_end<S: EntityLookup + ?Sized>(
    state: &S,
    id: EntityRef,
) -> Result<Command, NotUndoable> {
    let ends = ShiftPatch {
        ends_at: Some(None),
        ..ShiftPatch::default()
    };
    invert_shift_edit(state, id, &ends)
}

/// The inverse of a triage (`triaged`) or of its undo: the opposite command,
/// over the tasks it changed, the ones that did not already hold the value it
/// writes.
fn invert_triage<S: EntityLookup + ?Sized>(
    state: &S,
    ids: &[EntityRef],
    triaged: bool,
) -> Result<Command, NotUndoable> {
    let mut back = Vec::new();
    for id in ids {
        let task = state.task(*id).ok_or(NotUndoable::Unsupported)?;
        if task.triaged_at.is_some() != triaged {
            back.push(*id);
        }
    }
    if back.is_empty() {
        return Err(NotUndoable::Unsupported);
    }
    Ok(if triaged {
        Command::ReturnToInbox { ids: back }
    } else {
        Command::MarkTriaged { ids: back }
    })
}

/// The delete of `id`, for the kinds [`Command::Restore`] brings back.
pub(super) const fn delete_of(id: EntityRef) -> Option<Command> {
    Some(match id.kind() {
        EntityKind::Task => Command::DeleteTask(id),
        EntityKind::Stream => Command::DeleteStream {
            id,
            disposition: sunrise_domain::Disposition::Detach,
        },
        EntityKind::Context => Command::DeleteContext(id),
        EntityKind::Routine => Command::DeleteRoutine(id),
        EntityKind::Block => Command::DeleteBlock {
            id,
            scope: sunrise_domain::EditScope::All,
        },
        EntityKind::SavedView => Command::DeleteSavedView(id),
        EntityKind::Place => Command::DeletePlace(id),
        EntityKind::Shift => Command::DeleteShift(id),
        _ => return None,
    })
}

/// The patch that restores whatever `patch` is about to change.
///
/// One arm per field rather than a macro: `TaskPatch` uses `Option<Option<T>>`
/// for the clearable facets and plain `Option<T>` for the rest, and the two
/// invert differently. Every field is named, so one added to [`TaskPatch`]
/// does not compile here until it has an inverse.
///
/// `state`, `completed_at` and `cancel_reason` go back together: a write of
/// one changes the others.
fn inverse_task_patch(t: &Task, patch: &TaskPatch) -> TaskPatch {
    let moves_state =
        patch.state.is_some() || patch.completed_at.is_some() || patch.cancel_reason.is_some();
    TaskPatch {
        title: patch.title.as_ref().map(|_| t.title.clone()),
        body: patch.body.as_ref().map(|_| t.body.clone()),
        stream_id: patch.stream_id.map(|_| t.stream_id),
        contexts: patch
            .contexts
            .as_ref()
            .map(|_| t.contexts.iter().copied().collect()),
        priority: patch.priority.map(|_| t.priority),
        energy: patch.energy.as_ref().map(|_| t.energy.clone()),
        estimated_duration_s: patch.estimated_duration_s.map(|_| t.estimated_duration_s),
        planned_at: patch.planned_at.as_ref().map(|_| t.planned_at.clone()),
        late_acknowledged_at: patch.late_acknowledged_at.map(|_| t.late_acknowledged_at),
        never_stale: patch.never_stale.map(|_| t.never_stale),
        target_at: patch.target_at.as_ref().map(|_| t.target_at.clone()),
        hard_due_at: patch.hard_due_at.as_ref().map(|_| t.hard_due_at.clone()),
        scheduling_constraints: patch
            .scheduling_constraints
            .as_ref()
            .map(|_| t.scheduling_constraints.clone()),
        blocked_by: patch
            .blocked_by
            .as_ref()
            .map(|_| t.blocked_by.iter().copied().collect()),
        assignee: patch.assignee.map(|_| t.assignee),
        reminder_lead_s: patch.reminder_lead_s.map(|_| t.reminder_lead_s),
        archived: patch.archived.map(|_| t.archived),
        sort_order: patch.sort_order.as_ref().map(|_| t.sort_order.clone()),
        state: moves_state.then(|| t.state.clone()),
        completed_at: moves_state.then(|| t.completed_at.clone()),
        cancel_reason: moves_state.then(|| t.cancel_reason.clone()),
    }
}

/// The patch that puts back the state `t` is in, whatever it is, with the
/// moment it was finished and the reason it was dropped: undoing a reopen
/// returns a finished task to exactly what it was.
fn state_of(t: &Task) -> TaskPatch {
    TaskPatch {
        state: Some(t.state.clone()),
        completed_at: Some(t.completed_at.clone()),
        cancel_reason: Some(t.cancel_reason.clone()),
        ..TaskPatch::default()
    }
}

/// The task `id`, if the client is holding it.
fn task<S: EntityLookup + ?Sized>(state: &S, id: EntityRef) -> Result<&Task, NotUndoable> {
    state.task(id).ok_or(NotUndoable::Unsupported)
}
