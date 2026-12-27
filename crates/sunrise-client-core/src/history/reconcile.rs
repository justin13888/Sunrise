//! What a recorded step still means, once other devices have written since,
//! and the replay of what is left of it.
//!
//! A step takes back only what it wrote. It remembers which write each ending
//! and each deletion it made comes from ([`Held`]), and the vault replays it
//! only while those are the writes it holds ([`Core::replay`]): a later finish
//! or delete stays, even when it looks the same. What the vault refuses as it
//! stands (an edit of a deleted place, a name taken since, a plan that breaks
//! a hard constraint) is left out too, since trying again would not change
//! the answer and would keep every older step out of reach.
//!
//! The undo of a stream's deletion puts back the items the deletion moved out,
//! and is held to the same: an item goes back only while its home is the one
//! the deletion gave it. A redo deletes the stream with what it holds by then,
//! so the items are named anew each time it is deleted.
//!
//! What is left out leaves both sides of the step, so the redo after an undo
//! does not take it back either, and it is counted ([`Replayed::left_out`]) so
//! the user is told. A failure that is not a refusal keeps the step.

use std::collections::{BTreeMap, BTreeSet};

use sunrise_core::{
    BulkTaskAction, BulkTaskItem, Command, Core, CoreError, Facet, Mark, Marked, Replay,
};
use sunrise_domain::{TaskPatch, TriageAction};
use sunrise_id::{EntityKind, EntityRef};

use crate::undo::{rebind_creates, redo_of_create, Held, UndoEntry};

/// How much of a task leaves a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    /// All of it.
    Row,
    /// Its state, completion time and drop reason.
    Ending,
    /// Its place among the items a stream is brought back with.
    Home,
}

/// One command of a step about to be replayed, and the command that reverses
/// it.
#[derive(Debug, Clone)]
pub(super) struct Pair {
    pub(super) replayed: Command,
    pub(super) reverse: Command,
}

impl Pair {
    /// The pair without `part` of the rows `ids`, or `None` when that leaves
    /// nothing to replay or nothing to reverse.
    pub(super) fn without(self, ids: &BTreeSet<EntityRef>, part: Part) -> Option<Self> {
        Some(Self {
            replayed: without(self.replayed, ids, part)?,
            reverse: without(self.reverse, ids, part)?,
        })
    }

    /// The rows the pair is about. A create names none; the delete that
    /// reverses it does.
    fn rows(&self) -> Vec<EntityRef> {
        let named = rows(&self.replayed);
        if named.is_empty() {
            return rows(&self.reverse);
        }
        named
    }
}

/// Each command of `backward` with the one of `forward` it reverses, which
/// sits at the mirrored position ([`crate::undo::invert`]).
pub(super) fn pairs(backward: Vec<Command>, forward: Vec<Command>) -> Vec<Pair> {
    let reverse = forward.into_iter().rev();
    backward
        .into_iter()
        .zip(reverse)
        .map(|(replayed, reverse)| Pair { replayed, reverse })
        .collect()
}

/// [`pairs`], for a replay: a create is replayed as the restore of the entity
/// it made. Read off the step here, so one an earlier build wrote to disk with
/// its create is redone the same way.
fn replayed_pairs(backward: Vec<Command>, forward: Vec<Command>) -> Vec<Pair> {
    let mut pairs = pairs(backward, forward);
    for pair in &mut pairs {
        if let Some(restore) = redo_of_create(&pair.replayed, &pair.reverse) {
            pair.replayed = restore;
        }
    }
    pairs
}

/// The step that replays `pairs` in order, or `None` for no pair.
pub(super) fn entry_of(label: String, pairs: Vec<Pair>, held: Vec<Held>) -> Option<UndoEntry> {
    if pairs.is_empty() {
        return None;
    }
    let (backward, mut forward): (Vec<_>, Vec<_>) =
        pairs.into_iter().map(|p| (p.replayed, p.reverse)).unzip();
    forward.reverse();
    Some(UndoEntry {
        label,
        forward,
        backward,
        held,
    })
}

/// A facet whose values a replay put back as they were at `from`, now stored
/// by the write `to`, or one a command changed from `from` to `to` besides
/// what it names. A step that wrote them at `from` still owns them.
#[derive(Debug)]
pub(super) struct Renewed {
    pub(super) id: EntityRef,
    pub(super) facet: Facet,
    pub(super) from: Mark,
    pub(super) to: Mark,
}

/// What [`replay`] did with a step.
#[derive(Debug, Default)]
pub(super) struct Replayed {
    /// The part that was applied and changed something, still facing the way
    /// it was replayed.
    pub(super) applied: Option<UndoEntry>,
    /// The part from the first failure on, as it was recorded, and the
    /// failure.
    pub(super) failed: Option<(UndoEntry, CoreError)>,
    /// The rows that were left as they are, in whole or in part.
    pub(super) left_out: BTreeSet<EntityRef>,
    /// The facets it wrote back.
    pub(super) renewed: Vec<Renewed>,
    /// Whether a stream came back without the items its deletion moved out,
    /// because the step does not say which they were.
    pub(super) stream_alone: bool,
    /// The homes a replayed deletion of a stream gave to items the step did
    /// not hold, until they are part of `applied`.
    pub(super) emptied: Vec<Held>,
}

/// The home a stream's deletion gave an item, as the step's own: `was` is
/// what it replaced, and `wrote` what it wrote.
pub(super) fn held_home((was, wrote): (Marked, Mark)) -> Held {
    Held {
        id: was.id,
        facet: was.facet,
        wrote,
        replaced: was.mark,
    }
}

/// What takes back `delete`, a stream's deletion that moved `items` out.
/// `None` when `delete` is another command.
pub(super) fn putting_back(
    delete: &Command,
    items: impl Iterator<Item = EntityRef>,
) -> Option<Command> {
    match delete {
        Command::DeleteStream { id, .. } => Some(Command::RestoreStream {
            id: *id,
            items: items.collect(),
        }),
        _ => None,
    }
}

/// `moved` as the facets it hands on: what a command changed besides what it
/// names is no other step's loss.
pub(super) fn renewed(moved: Vec<(Marked, Mark)>) -> impl Iterator<Item = Renewed> {
    moved.into_iter().map(|(was, to)| Renewed {
        id: was.id,
        facet: was.facet,
        from: was.mark,
        to,
    })
}

/// Facets, each once.
pub(super) type Facets = BTreeSet<(EntityRef, Facet)>;

/// The mark each facet a step wrote carries, as its commands are replayed.
type Marks = BTreeMap<(EntityRef, Facet), Mark>;

/// Submit `entry`'s `backward`, as far as other devices have left it
/// something to do, stopping at the first failure.
///
/// `watched` is what the other steps hold. A facet of theirs that a command
/// changes with it, as a routine's deletion takes its occurrences back and its
/// restore gives them again, stays theirs ([`Renewed`]). One this step holds
/// too is told apart by [`Held::replaced`] instead. The homes this step holds
/// are watched as well: a plain move is taken back whoever has moved the task
/// since, so it is not asked for, and its mark still has to be known.
pub(super) async fn replay(core: &Core, entry: UndoEntry, watched: &Facets) -> Replayed {
    let label = entry.label;
    let mut marks: Marks = entry
        .held
        .iter()
        .map(|h| ((h.id, h.facet), h.wrote.clone()))
        .collect();
    let watched: Vec<_> = watched
        .iter()
        .filter(|facet| !marks.contains_key(facet))
        .chain(marks.keys().filter(|(_, facet)| *facet == Facet::Home))
        .copied()
        .collect();
    let mut out = Replayed::default();
    let mut applied = Vec::new();
    let mut minted = Vec::new();
    let mut rest = replayed_pairs(entry.backward, entry.forward).into_iter();
    while let Some(pair) = rest.next() {
        match apply(core, pair.clone(), &watched, &mut marks, &mut out).await {
            Ok(Some((pair, entity))) => {
                applied.push(pair);
                minted.push(entity);
            }
            Ok(None) => {}
            Err(e) => {
                let left = std::iter::once(pair).chain(rest).collect();
                let held = entry
                    .held
                    .iter()
                    .map(|h| Held {
                        wrote: marks[&(h.id, h.facet)].clone(),
                        ..h.clone()
                    })
                    .collect();
                out.failed = entry_of(label.clone(), left, held).map(|left| (left, e));
                break;
            }
        }
    }
    let Some(mut applied) = entry_of(label, applied, Vec::new()) else {
        return out;
    };
    // Attaching a file again makes a *different* attachment. The way back out
    // has to name that one, or the next undo would detach one already
    // detached and leave this one for ever.
    rebind_creates(&applied.backward, &mut applied.forward, &minted);
    for h in entry.held {
        let wrote = marks[&(h.id, h.facet)].clone();
        if wrote == h.wrote {
            continue;
        }
        // A create replaced no write, so undoing one puts none back.
        if h.replaced != h.wrote {
            out.renewed.push(Renewed {
                id: h.id,
                facet: h.facet,
                from: h.replaced,
                to: wrote.clone(),
            });
        }
        applied.held.push(Held {
            wrote,
            replaced: h.wrote,
            ..h
        });
    }
    applied.held.append(&mut out.emptied);
    hold_created(core, &mut applied).await;
    out.applied = Some(applied);
    out
}

/// Remember the creates among `entry`'s `backward` as its own: the entity
/// each minted is deleted again only while no other device has deleted or
/// restored it. An entity whose mark cannot be read stays unowned, so its
/// undo leaves it.
pub(super) async fn hold_created(core: &Core, entry: &mut UndoEntry) {
    let created: Vec<_> = entry
        .forward
        .iter()
        .zip(entry.backward.iter().rev())
        .filter(|(_, replayed)| crate::undo::is_create(replayed))
        .flat_map(|(delete, _)| facets(delete))
        .collect();
    if created.is_empty() {
        return;
    }
    for m in core.marks(&created).await.unwrap_or_default() {
        entry.held.push(Held {
            id: m.id,
            facet: m.facet,
            replaced: m.mark.clone(),
            wrote: m.mark,
        });
    }
}

/// Submit what is left of one command of a step, and return the pair it
/// changed something as, with the entity it touched: `None` when there was
/// nothing left to change. The rows left out, and the facets of `watched` the
/// command changed, are added to `out`.
///
/// Each round of the loop drops at least one row or ending, or ends it.
///
/// The entity matters for exactly one command shape: an attachment's create,
/// whose entity is minted here and nowhere else.
async fn apply(
    core: &Core,
    mut pair: Pair,
    watched: &[(EntityRef, Facet)],
    marks: &mut Marks,
    out: &mut Replayed,
) -> Result<Option<(Pair, EntityRef)>, CoreError> {
    loop {
        let named = pair.rows();
        let left_out = &mut out.left_out;
        // What a skip or an un-skip wrote of its occurrence is read off what
        // the step holds: the command names no task.
        let of_occurrence = is_skip(&pair.replayed);
        let written = if of_occurrence {
            marks.keys().copied().collect()
        } else {
            facets(&pair.replayed)
        };
        let expected: Vec<_> = written
            .into_iter()
            .map(|(id, facet)| Marked {
                id,
                facet,
                mark: marks.get(&(id, facet)).cloned().unwrap_or_default(),
            })
            .collect();
        let left = match core.replay(&pair.replayed, &expected, watched).await? {
            Replay::Applied {
                result,
                marks: now,
                moved,
                rehomed,
            } => {
                let (own, others): (Vec<_>, Vec<_>) = moved
                    .into_iter()
                    .partition(|(was, _)| marks.contains_key(&(was.id, was.facet)));
                for moved in own {
                    // Not when another write had replaced it: what the step
                    // before this one wrote was no longer there to put back.
                    follow(marks, moved);
                }
                out.renewed.extend(renewed(others));
                if let Some(back) =
                    putting_back(&pair.replayed, rehomed.iter().map(|(was, _)| was.id))
                {
                    pair.reverse = back;
                }
                for moved in rehomed {
                    out.emptied.extend(follow(marks, moved).map(held_home));
                }
                out.stream_alone |= matches!(&pair.replayed, Command::Restore(id)
                    if id.kind() == EntityKind::Stream);
                marks.extend(now.into_iter().map(|m| ((m.id, m.facet), m.mark)));
                if result.logged_nothing() {
                    left_out.extend(named);
                    return Ok(None);
                }
                let unchanged = result.unchanged.iter().copied().collect();
                left_out.extend(&unchanged);
                let changed = pair.without(&unchanged, Part::Row);
                return Ok(changed.map(|pair| (pair, result.entity)));
            }
            Replay::Superseded(facets) => {
                left_out.extend(facets.iter().map(|(id, _)| *id));
                if of_occurrence {
                    return Ok(None);
                }
                let of = |facet| {
                    let of = facets.iter().filter(|(_, f)| *f == facet);
                    of.map(|(id, _)| *id).collect()
                };
                let left = pair
                    .without(&of(Facet::Ending), Part::Ending)
                    .and_then(|pair| pair.without(&of(Facet::Home), Part::Home))
                    .and_then(|pair| pair.without(&of(Facet::Deletion), Part::Row));
                if left.is_none() {
                    left_out.extend(named);
                }
                left
            }
            Replay::Refused { rows } if rows.is_empty() => {
                left_out.extend(named);
                None
            }
            Replay::Refused { rows } => {
                left_out.extend(&rows);
                pair.without(&rows.into_iter().collect(), Part::Row)
            }
        };
        match left {
            Some(left) => pair = left,
            None => return Ok(None),
        }
    }
}

/// Move the mark the step holds of what `moved` names on to the one it carries
/// now. Gives `moved` back when the step holds none, or holds another than the
/// one replaced.
fn follow(marks: &mut Marks, moved: (Marked, Mark)) -> Option<(Marked, Mark)> {
    match marks.get_mut(&(moved.0.id, moved.0.facet)) {
        Some(held) if *held == moved.0.mark => {
            *held = moved.1;
            None
        }
        _ => Some(moved),
    }
}

/// Whether `cmd` skips an occurrence or gives one back.
pub(super) const fn is_skip(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::SkipRoutineOccurrence { .. } | Command::UnskipRoutineOccurrence { .. }
    )
}

/// The facets `cmd` writes only while they are the step's own: the endings and
/// deletions, but for the occurrence a skip or an un-skip is of ([`is_skip`]),
/// whose task the routine names, and the homes of the items a stream is
/// brought back with.
pub(super) fn facets(cmd: &Command) -> Vec<(EntityRef, Facet)> {
    let of = |item: &BulkTaskItem| {
        let facet = match &item.action {
            BulkTaskAction::Complete => Facet::Ending,
            BulkTaskAction::Update(patch) if writes_ending(patch) => Facet::Ending,
            BulkTaskAction::Delete | BulkTaskAction::Restore => Facet::Deletion,
            BulkTaskAction::Update(_) | BulkTaskAction::DeferTo(_) => return None,
        };
        Some((item.id, facet))
    };
    match cmd {
        Command::BulkTasks(items) => items.iter().filter_map(of).collect(),
        Command::Triage { ids, action } if ends(action) => {
            ids.iter().map(|id| (*id, Facet::Ending)).collect()
        }
        Command::RestoreStream { id, items } => std::iter::once((*id, Facet::Deletion))
            .chain(items.iter().map(|item| (*item, Facet::Home)))
            .collect(),
        Command::Restore(id)
        | Command::DeleteTask(id)
        | Command::DeleteStream { id, .. }
        | Command::DeleteContext(id)
        | Command::DeleteRoutine(id)
        | Command::DeleteSavedView(id)
        | Command::DeletePlace(id)
        | Command::DeleteShift(id)
        | Command::DetachFile(id)
        | Command::DeleteBlock { id, .. } => vec![(*id, Facet::Deletion)],
        _ => BulkTaskItem::of_command(cmd)
            .as_ref()
            .and_then(of)
            .into_iter()
            .collect(),
    }
}

/// The homes `cmd` writes by moving what it names. Another device's later move
/// does not keep them from being written, unlike those of [`facets`]: a step
/// holds them so that an older one, which gave the item the home it was moved
/// from, still owns that home once the move is undone.
pub(super) fn homes(cmd: &Command) -> Vec<(EntityRef, Facet)> {
    let of = |item: &BulkTaskItem| match &item.action {
        BulkTaskAction::Update(patch) if patch.stream_id.is_some() => Some((item.id, Facet::Home)),
        _ => None,
    };
    match cmd {
        Command::BulkTasks(items) => items.iter().filter_map(of).collect(),
        Command::UpdateStream { id, patch } if patch.parent_id.is_some() => {
            vec![(*id, Facet::Home)]
        }
        Command::UpdateRoutine { id, patch, .. } if patch.template.is_some() => {
            vec![(*id, Facet::Home)]
        }
        _ => BulkTaskItem::of_command(cmd)
            .as_ref()
            .and_then(of)
            .into_iter()
            .collect(),
    }
}

/// Whether `patch` writes a task's state, or what goes with it.
const fn writes_ending(patch: &TaskPatch) -> bool {
    patch.state.is_some() || patch.completed_at.is_some() || patch.cancel_reason.is_some()
}

/// Whether a triage action finishes or drops its tasks.
const fn ends(action: &TriageAction) -> bool {
    match action {
        TriageAction::AlreadyDone { .. } | TriageAction::Drop { .. } => true,
        TriageAction::Defer { .. } | TriageAction::Keep | TriageAction::NeverStale => false,
    }
}

/// The entities `cmd` names as the ones it changes. None for a create.
fn rows(cmd: &Command) -> Vec<EntityRef> {
    match cmd {
        Command::BulkTasks(items) => items.iter().map(|i| i.id).collect(),
        Command::Triage { ids, .. }
        | Command::MarkTriaged { ids }
        | Command::ReturnToInbox { ids }
        | Command::MoveTasks { ids, .. } => ids.clone(),
        Command::SetBlocker { id, .. }
        | Command::UpdateStream { id, .. }
        | Command::UpdateContext { id, .. }
        | Command::UpdateRoutine { id, .. }
        | Command::UpdateSavedView { id, .. }
        | Command::UpdatePlace { id, .. }
        | Command::UpdateShift { id, .. }
        | Command::EndShift { id, .. } => vec![*id],
        _ => match BulkTaskItem::of_command(cmd) {
            Some(item) => vec![item.id],
            None => facets(cmd).into_iter().map(|(id, _)| id).collect(),
        },
    }
}

/// `cmd` without `part` of the rows `ids`, or `None` when nothing is left:
/// the engine refuses a command over no task.
fn without(cmd: Command, ids: &BTreeSet<EntityRef>, part: Part) -> Option<Command> {
    // Only a stream's restore names items by their home.
    let by_home = part == Part::Home && !matches!(cmd, Command::RestoreStream { .. });
    if ids.is_empty() || by_home {
        return Some(cmd);
    }
    let left = |mut named: Vec<EntityRef>| {
        named.retain(|id| !ids.contains(id));
        (!named.is_empty()).then_some(named)
    };
    let whole = part == Part::Row;
    match cmd {
        Command::BulkTasks(items) => {
            let items: Vec<_> = items
                .into_iter()
                .filter_map(|item| item_without(item, ids, part))
                .collect();
            (!items.is_empty()).then_some(Command::BulkTasks(items))
        }
        Command::Triage { ids, action } if whole || ends(&action) => Some(Command::Triage {
            ids: left(ids)?,
            action,
        }),
        Command::MarkTriaged { ids } if whole => Some(Command::MarkTriaged { ids: left(ids)? }),
        Command::ReturnToInbox { ids } if whole => Some(Command::ReturnToInbox { ids: left(ids)? }),
        Command::MoveTasks { ids, after, before } if whole => Some(Command::MoveTasks {
            ids: left(ids)?,
            after,
            before,
        }),
        Command::RestoreStream { id, mut items } if part != Part::Ending => {
            items.retain(|item| !ids.contains(item));
            (!whole || !ids.contains(&id)).then_some(Command::RestoreStream { id, items })
        }
        cmd if whole => (!rows(&cmd).iter().any(|id| ids.contains(id))).then_some(cmd),
        cmd => match BulkTaskItem::of_command(&cmd) {
            Some(item) if ids.contains(&item.id) => {
                item_without(item, ids, part).map(|item| item.as_command())
            }
            _ => Some(cmd),
        },
    }
}

/// [`without`], for one item of a bulk command.
fn item_without(item: BulkTaskItem, ids: &BTreeSet<EntityRef>, part: Part) -> Option<BulkTaskItem> {
    if !ids.contains(&item.id) {
        return Some(item);
    }
    if part == Part::Row {
        return None;
    }
    let action = match item.action {
        BulkTaskAction::Complete => return None,
        BulkTaskAction::Update(patch) => {
            let patch = TaskPatch {
                state: None,
                completed_at: None,
                cancel_reason: None,
                ..*patch
            };
            if writes_nothing(&patch) {
                return None;
            }
            BulkTaskAction::Update(Box::new(patch))
        }
        other => other,
    };
    Some(BulkTaskItem {
        id: item.id,
        action,
    })
}

/// Whether `patch` names no field. Every field is listed, so one added to
/// [`TaskPatch`] does not compile here until it is.
const fn writes_nothing(patch: &TaskPatch) -> bool {
    matches!(
        patch,
        TaskPatch {
            title: None,
            body: None,
            stream_id: None,
            contexts: None,
            state: None,
            priority: None,
            energy: None,
            estimated_duration_s: None,
            planned_at: None,
            target_at: None,
            hard_due_at: None,
            scheduling_constraints: None,
            blocked_by: None,
            assignee: None,
            reminder_lead_s: None,
            archived: None,
            sort_order: None,
            late_acknowledged_at: None,
            never_stale: None,
            completed_at: None,
            cancel_reason: None,
        }
    )
}
