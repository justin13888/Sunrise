//! An editor's form, turned into the patch that carries only what changed.
//!
//! An edit form shows a handful of an entity's fields, seeded from the stored
//! entity, and hands back what the user left on screen. The patch the core
//! applies is split-optional: a field left `None` is untouched. So a form
//! that posts every field it renders rewrites values the user never changed,
//! and a time it rewrites loses its kind — an all-day deadline becomes an
//! instant at local midnight, a floating plan is pinned to this device's
//! zone, and a kind a newer build wrote is replaced by its stand-in
//! (#515; `docs/11-adr/0066-times-survive-travel.md` §4, "an editor writes
//! only the fields it changed, and a time it did not change keeps its kind").
//!
//! Each editor here has three parts: the **stored** fields it compares
//! against, the **form** the client hands back, and a `*_patch` function from
//! the pair to the domain patch. A `*_form` function seeds a form from the
//! stored fields, so a form left alone produces an empty patch by
//! construction. Times cross as [`PickedTime`]s and are compared and written
//! by [`crate::civil::field_edit`].

use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use sunrise_domain::planner::{carried, edited_event, EndPick, SeriesPick};
use sunrise_domain::{
    end_of_series, Block, BlockException, BlockPatch, CivilOffset, Energy, RRule, Routine,
    RoutineCatchupPolicy, RoutinePatch, ShiftPolicy, SunriseTime, Task, TaskPatch, TaskTemplate,
};
use sunrise_id::EntityRef;
use thiserror::Error;

use crate::civil::{
    field_edit, instant, same_kind_at, seed_ms, stored_end, value_at, CivilError, PickedTime,
    TimeKind,
};

/// Why a form could not become a patch.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EditorError {
    /// A title is required and the form's is blank.
    #[error("a title is required")]
    EmptyTitle,
    /// A block's end is not after its start.
    #[error("a block must end after it starts")]
    EndNotAfterStart,
    /// The times picked cannot be stored, and what would be is what the block
    /// already has: an end in the second pass of a repeated hour (#1601).
    #[error("the end picked is in an hour that happens twice that night and cannot be kept, so nothing was saved")]
    CannotKeepTimes,
    /// A time could not be read or written.
    #[error(transparent)]
    Time(#[from] CivilError),
}

/// The kind a deadline the user picks for the first time is written as.
///
/// A date-and-time picker yields a wall-clock time with no zone named, which
/// `docs/10-cross-cutting/time.md` §1 writes as `floating`: a deadline set at
/// 17:00 is 17:00 wherever its owner is. The Apple editor wrote an instant.
pub const NEW_DEADLINE_KIND: TimeKind = TimeKind::Floating;

/// The task fields the task editor shows, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskFields {
    /// Title.
    pub title: String,
    /// Priority 1..=5.
    pub priority: Option<u8>,
    /// Energy facet.
    pub energy: Option<Energy>,
    /// Estimate, in seconds.
    pub estimated_duration_s: Option<u64>,
    /// The soft deadline (ADR-0047 §1).
    pub target_at: Option<SunriseTime>,
    /// The hard deadline.
    pub hard_due_at: Option<SunriseTime>,
}

impl From<&Task> for TaskFields {
    fn from(t: &Task) -> Self {
        Self {
            title: t.title.clone(),
            priority: t.priority,
            energy: t.energy.clone(),
            estimated_duration_s: t.estimated_duration_s,
            target_at: t.target_at.clone(),
            hard_due_at: t.hard_due_at.clone(),
        }
    }
}

/// What the task editor hands back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskForm {
    /// Title; trimmed before it is compared.
    pub title: String,
    /// Priority 1..=5, or `None` for none.
    pub priority: Option<u8>,
    /// Energy facet, or `None` for any.
    pub energy: Option<Energy>,
    /// Estimate in seconds, or `None` (a zero estimate is none).
    pub estimated_duration_s: Option<u64>,
    /// The soft-deadline picker, or `None` when it is switched off.
    pub target_at: Option<PickedTime>,
    /// The hard-deadline picker, or `None` when it is switched off.
    pub hard_due_at: Option<PickedTime>,
}

/// The task editor's form, seeded from `stored`.
#[must_use]
pub fn task_form(stored: &TaskFields, reader: &TimeZone) -> TaskForm {
    TaskForm {
        title: stored.title.clone(),
        priority: stored.priority,
        energy: stored.energy.clone(),
        estimated_duration_s: stored.estimated_duration_s,
        target_at: stored.target_at.as_ref().map(|v| PickedTime {
            ms: seed_ms(v, reader),
            kind: None,
        }),
        hard_due_at: stored.hard_due_at.as_ref().map(|v| PickedTime {
            ms: seed_ms(v, reader),
            kind: None,
        }),
    }
}

/// The patch the task editor's `form` makes to `stored`: only the fields
/// that changed, and each deadline in the kind it already had.
///
/// # Errors
/// [`EditorError::EmptyTitle`] for a blank title, and
/// [`EditorError::Time`] when the deadline cannot be written.
pub fn task_patch(
    stored: &TaskFields,
    form: &TaskForm,
    reader: &TimeZone,
) -> Result<TaskPatch, EditorError> {
    let title = form.title.trim();
    if title.is_empty() {
        return Err(EditorError::EmptyTitle);
    }
    let estimate = form.estimated_duration_s.filter(|s| *s > 0);
    Ok(TaskPatch {
        title: (title != stored.title).then(|| title.to_owned()),
        priority: changed(stored.priority.as_ref(), form.priority),
        energy: changed(stored.energy.as_ref(), form.energy.clone()),
        estimated_duration_s: changed(stored.estimated_duration_s.as_ref(), estimate),
        target_at: field_edit(
            stored.target_at.as_ref(),
            form.target_at,
            NEW_DEADLINE_KIND,
            reader,
        )?,
        hard_due_at: field_edit(
            stored.hard_due_at.as_ref(),
            form.hard_due_at,
            NEW_DEADLINE_KIND,
            reader,
        )?,
        ..TaskPatch::default()
    })
}

/// Whether `patch` changes nothing, so a client can skip the write (and the
/// undo step it would push).
#[must_use]
pub fn task_patch_is_empty(patch: &TaskPatch) -> bool {
    let TaskPatch {
        title,
        body,
        stream_id,
        contexts,
        state,
        priority,
        energy,
        estimated_duration_s,
        planned_at,
        target_at,
        hard_due_at,
        scheduling_constraints,
        blocked_by,
        assignee,
        reminder_lead_s,
        archived,
        sort_order,
        late_acknowledged_at,
        never_stale,
        completed_at,
        cancel_reason,
    } = patch;
    title.is_none()
        && body.is_none()
        && stream_id.is_none()
        && contexts.is_none()
        && state.is_none()
        && priority.is_none()
        && energy.is_none()
        && estimated_duration_s.is_none()
        && planned_at.is_none()
        && target_at.is_none()
        && hard_due_at.is_none()
        && scheduling_constraints.is_none()
        && blocked_by.is_none()
        && assignee.is_none()
        && reminder_lead_s.is_none()
        && archived.is_none()
        && sort_order.is_none()
        && late_acknowledged_at.is_none()
        && never_stale.is_none()
        && completed_at.is_none()
        && cancel_reason.is_none()
}

/// The kind a block editor's picker shows for a stored bound.
///
/// The picker offers zoned, floating and instant. All-day has no entry — a
/// block is a range within a day — and neither has a kind this build does
/// not know, so both read as zoned, which is what saving a change to them
/// makes them.
#[must_use]
pub const fn block_picker_kind(value: &SunriseTime) -> TimeKind {
    match TimeKind::of(value) {
        Some(TimeKind::Instant) => TimeKind::Instant,
        Some(TimeKind::Floating) => TimeKind::Floating,
        Some(TimeKind::Zoned | TimeKind::AllDay) | None => TimeKind::Zoned,
    }
}

/// Whether a moved bound can keep its stored kind: everything but an all-day
/// date (a grid gives it a time of day) and a kind this build cannot write.
pub(crate) const fn keeps_kind_on_grid(value: &SunriseTime) -> bool {
    matches!(
        TimeKind::of(value),
        Some(TimeKind::Instant | TimeKind::Zoned | TimeKind::Floating)
    )
}

/// What the block editor hands back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockForm {
    /// Title; trimmed, and blank clears it.
    pub title: String,
    /// Follow the single bound task's title.
    pub title_track_task: bool,
    /// Start picker, epoch milliseconds.
    pub starts_at_ms: i64,
    /// End picker, epoch milliseconds.
    pub ends_at_ms: i64,
    /// The kind picker.
    pub kind: TimeKind,
}

/// The block editor's form, seeded from `block`.
///
/// The **stored** title, not the resolved one a grid row renders: that may be
/// a bound task's live title, and writing it back would turn a tracking block
/// into one with a hard-coded copy of a name it was following.
#[must_use]
pub fn block_form(block: &Block, reader: &TimeZone) -> BlockForm {
    BlockForm {
        title: block.title.clone().unwrap_or_default(),
        title_track_task: block.title_track_task,
        starts_at_ms: seed_ms(&block.starts_at, reader),
        ends_at_ms: seed_ms(&block.ends_at, reader),
        kind: block_picker_kind(&block.starts_at),
    }
}

/// The patch the block editor's `form` makes to `block`.
///
/// A bound is written when its moment moved or the kind picker changed.
/// With the kind unchanged, a moved bound keeps its stored kind and zone
/// ([`crate::civil::same_kind_at`]); the Apple editor re-expressed it in the
/// picker's kind in this device's zone, which re-pinned a Berlin 09:00 to
/// wherever the editor was opened. A changed kind writes both bounds fresh in
/// the reader's zone, so the two stay the same kind
/// (`docs/10-cross-cutting/time.md` §1). An end is written by
/// [`crate::civil::stored_end`], so the block is never shorter than the form
/// shows.
///
/// # Errors
/// [`EditorError::EndNotAfterStart`] when the form's end is not after its
/// start, [`EditorError::CannotKeepTimes`] when the times picked would be stored
/// as the ones it has, and [`EditorError::Time`] when a bound cannot be written.
pub fn block_patch(
    block: &Block,
    form: &BlockForm,
    reader: &TimeZone,
) -> Result<BlockPatch, EditorError> {
    let edit = TimesEdit::of(block, form, reader)?;
    let written = |stored: &SunriseTime, ms: i64, moved: bool| {
        if edit.rewrite {
            value_at(ms, form.kind, reader).map(Some)
        } else if moved {
            same_kind_at(stored, ms, reader)
        } else {
            Ok(None)
        }
    };
    let starts_at = written(&block.starts_at, form.starts_at_ms, edit.moved[0])?;
    let ends_at = written(&block.ends_at, form.ends_at_ms, edit.moved[1])?
        .map(|end| stored_end(&end, form.ends_at_ms, reader))
        .transpose()?;
    let patch = BlockPatch {
        starts_at: starts_at.filter(|t| *t != block.starts_at),
        ends_at: ends_at.filter(|t| *t != block.ends_at),
        ..title_patch(block, form)
    };
    if patch.starts_at.is_none()
        && patch.ends_at.is_none()
        && edit.shows_others(block, form, reader)
    {
        return Err(EditorError::CannotKeepTimes);
    }
    Ok(patch)
}

/// The patch the block editor's `form`, opened on the event `event` of a
/// repeating block, makes to every event of the series anchored at `anchor`.
///
/// A bound that was picked is the clock time picked, on every event, and one
/// left alone keeps the time it stores: the domain's one rule for an edit of a
/// series ([`edited_event`], [`carried`]), which a drag follows too. Where the
/// result is not what the form shows, [`series_times`] says so. With
/// `event` as its own anchor this is the patch of the block that continues the
/// series from it, for *this and following events*.
///
/// # Errors
/// What [`block_patch`] raises, but for times that cannot be kept only where the
/// title is not changed either: [`series_times`] told of them, and the title is
/// saved.
pub fn series_patch(
    event: &Block,
    anchor: &Block,
    form: &BlockForm,
    reader: &TimeZone,
) -> Result<BlockPatch, EditorError> {
    let end = EndPick::At(instant(form.ends_at_ms)?);
    let patch = series_edit(event, anchor, form, end, reader)?;
    let empty = patch.starts_at.is_none()
        && patch.ends_at.is_none()
        && patch.title.is_none()
        && patch.title_track_task.is_none();
    if empty && TimesEdit::of(event, form, reader)?.shows_others(event, form, reader) {
        return Err(EditorError::CannotKeepTimes);
    }
    Ok(patch)
}

/// The patch of an edit of the event `event` that reaches the series anchored
/// at `anchor`: `form` with its end read as `end` says, unless the form left
/// the end alone.
pub(crate) fn series_edit(
    event: &Block,
    anchor: &Block,
    form: &BlockForm,
    end: EndPick,
    reader: &TimeZone,
) -> Result<BlockPatch, EditorError> {
    let title = title_patch(event, form);
    let edit = TimesEdit::of(event, form, reader)?;
    let Some(kind) = edit.kind(event, form, reader)? else {
        return Ok(title);
    };
    // A changed kind rewrites both bounds, each from what the form shows.
    let [start_moved, end_moved] = edit.moved.map(|moved| moved || edit.rewrite);
    let pick = SeriesPick {
        start: start_moved
            .then(|| instant(form.starts_at_ms))
            .transpose()?,
        end: if end_moved || end == EndPick::KeepsLength {
            end
        } else {
            EndPick::Stays
        },
    };
    let (starts_at, ends_at) = if TimeKind::of(&kind) == Some(TimeKind::Instant) {
        // An instant has no clock time: each bound moves by the time picked.
        let by = |bound: &SunriseTime, was: &SunriseTime, to: i64| {
            let moved = seed_ms(bound, reader).saturating_add(to - seed_ms(was, reader));
            Ok::<_, EditorError>(SunriseTime::instant(instant(moved)?))
        };
        (
            by(&anchor.starts_at, &event.starts_at, form.starts_at_ms)?,
            by(&anchor.ends_at, &event.ends_at, form.ends_at_ms)?,
        )
    } else {
        let was = (&event.starts_at, &event.ends_at);
        let (start, end) =
            edited_event(was, pick, &kind, reader).ok_or(EditorError::EndNotAfterStart)?;
        let carry = |bound: &SunriseTime, was: &SunriseTime, now: &SunriseTime, ms: i64| {
            carried(bound, was, now, reader).ok_or(CivilError::OutOfRange { ms })
        };
        (
            carry(&anchor.starts_at, was.0, &start, form.starts_at_ms)?,
            carry(&anchor.ends_at, was.1, &end, form.ends_at_ms)?,
        )
    };
    Ok(BlockPatch {
        starts_at: Some(starts_at).filter(|t| *t != anchor.starts_at),
        ends_at: Some(ends_at).filter(|t| *t != anchor.ends_at),
        ..title
    })
}

/// The clock times every event of a series gets from an edit of one of them,
/// where those are not the ones on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesTimes {
    /// When each starts, on the edited event's day.
    pub starts_at: DateTime,
    /// When each ends.
    pub ends_at: DateTime,
    /// The zone the two are told in, when it is not the reader's.
    pub timezone: Option<String>,
}

/// What to tell the person before `form`, opened on the occurrence `key` of a
/// series, is sent to more than that event: the clock times every event will
/// have, or `None` where they are the ones the form shows (#1576).
///
/// They differ on a night the clock changes: a bound left alone in the hour it
/// skips is shown later than every event has it, and an end picked in the
/// second pass of a repeated hour has no clock time, and can leave every event
/// as it was (#1601). `keeps_length` is a move of the whole event, whose length
/// that night can be another. Nothing is told
/// of an event an exception moved, whose series keeps its distance from it, nor
/// of an edit that will be refused.
#[must_use]
pub fn series_times(
    event: &Block,
    key: &str,
    form: &BlockForm,
    keeps_length: bool,
    reader: &TimeZone,
) -> Option<SeriesTimes> {
    if event.exceptions.get(key).is_some_and(BlockException::moves) {
        return None;
    }
    let end = if keeps_length {
        EndPick::KeepsLength
    } else {
        EndPick::At(instant(form.ends_at_ms).ok()?)
    };
    let patch = series_edit(event, event, form, end, reader).ok()?;
    if !TimesEdit::of(event, form, reader).ok()?.changes() {
        return None;
    }
    let gets = |new: Option<SunriseTime>, stored: &SunriseTime, shown: i64| {
        clock_time(&new.unwrap_or_else(|| stored.clone()), shown, reader)
    };
    let (starts_at, name, same_start) = gets(patch.starts_at, &event.starts_at, form.starts_at_ms)?;
    let (ends_at, _, same_end) = gets(patch.ends_at, &event.ends_at, form.ends_at_ms)?;
    (!same_start || !same_end).then(|| SeriesTimes {
        starts_at,
        ends_at,
        timezone: name.filter(|n| reader.iana_name() != Some(n.as_str())),
    })
}

/// The clock time `value` stores, the zone it names, and whether it is the one
/// the moment `shown` has there. `None` for a kind with no clock time.
fn clock_time(
    value: &SunriseTime,
    shown: i64,
    reader: &TimeZone,
) -> Option<(DateTime, Option<String>, bool)> {
    let (civil, name) = match value {
        SunriseTime::Floating { civil } => (*civil, None),
        SunriseTime::Zoned { civil, tz } => (*civil, Some(tz.clone())),
        _ => return None,
    };
    let clock = name.as_deref().and_then(|n| TimeZone::get(n).ok());
    let clock = clock.unwrap_or_else(|| reader.clone());
    let same = instant(shown).ok()?.to_zoned(clock).datetime() == civil;
    Some((civil, name, same))
}

/// Which of a block's times a form changes.
struct TimesEdit {
    /// Whether the start and the end were moved.
    moved: [bool; 2],
    /// Whether both are rewritten in the kind the form picks: when that kind
    /// changed, or when a bound that moved has no picker entry of its own
    /// (all-day, or unknown). Either way the stored kind cannot be kept, and
    /// rewriting one bound alone would leave the two of different kinds.
    rewrite: bool,
}

impl TimesEdit {
    fn of(block: &Block, form: &BlockForm, reader: &TimeZone) -> Result<Self, EditorError> {
        let bounds = [
            (&block.starts_at, form.starts_at_ms),
            (&block.ends_at, form.ends_at_ms),
        ];
        let moved = bounds.map(|(stored, ms)| ms != seed_ms(stored, reader));
        let rewrite = form.kind != block_picker_kind(&block.starts_at)
            || bounds
                .iter()
                .zip(moved)
                .any(|((stored, _), m)| m && !keeps_kind_on_grid(stored));
        let edit = Self { moved, rewrite };
        // A night that skips an hour can show an event with no length. Saving
        // it untouched changes nothing, so there is nothing to refuse.
        if edit.changes() && form.ends_at_ms <= form.starts_at_ms {
            return Err(EditorError::EndNotAfterStart);
        }
        Ok(edit)
    }

    fn changes(&self) -> bool {
        self.rewrite || self.moved.contains(&true)
    }

    /// Whether the form changed the times and shows other clock times than
    /// `block` stores.
    fn shows_others(&self, block: &Block, form: &BlockForm, reader: &TimeZone) -> bool {
        let differs = |stored: &SunriseTime, shown: i64| {
            clock_time(stored, shown, reader).is_some_and(|(_, _, same)| !same)
        };
        self.changes()
            && (differs(&block.starts_at, form.starts_at_ms)
                || differs(&block.ends_at, form.ends_at_ms))
    }

    /// A value of the kind and zone the times are written in, or `None` when
    /// the form changes neither.
    fn kind(
        &self,
        block: &Block,
        form: &BlockForm,
        reader: &TimeZone,
    ) -> Result<Option<SunriseTime>, CivilError> {
        Ok(if self.rewrite {
            Some(value_at(form.starts_at_ms, form.kind, reader)?)
        } else {
            self.changes().then(|| block.starts_at.clone())
        })
    }
}

/// The fields of the patch that are not times.
fn title_patch(block: &Block, form: &BlockForm) -> BlockPatch {
    let title = form.title.trim();
    BlockPatch {
        starts_at: None,
        ends_at: None,
        title: (Some(title) != block.title.as_deref().or(Some("")))
            .then(|| (!title.is_empty()).then(|| title.to_owned())),
        title_track_task: (form.title_track_task != block.title_track_task)
            .then_some(form.title_track_task),
        stream_id: None,
    }
}

/// The routine fields the routine editor shows, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineFields {
    /// The task each occurrence generates.
    pub template: TaskTemplate,
    /// The recurrence.
    pub rrule: RRule,
    /// IANA zone the rule expands in.
    pub timezone: String,
    /// What happens to occurrences missed offline.
    pub catchup_policy: RoutineCatchupPolicy,
    /// Series end (`floating` or `all_day`).
    pub ends_at: Option<SunriseTime>,
    /// The anchor: the first day, and the time of day or `all_day`.
    pub starts_at: SunriseTime,
    /// What it does while a context shift is in force.
    pub shift_policy: ShiftPolicy,
}

impl From<&Routine> for RoutineFields {
    fn from(r: &Routine) -> Self {
        Self {
            template: r.template.clone(),
            rrule: r.rrule.clone(),
            timezone: r.timezone.clone(),
            catchup_policy: r.catchup_policy.clone(),
            ends_at: r.ends_at.clone(),
            starts_at: r.starts_at.clone(),
            shift_policy: r.shift_policy.clone(),
        }
    }
}

/// What the routine editor hands back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineForm {
    /// Title of each generated task; trimmed.
    pub title: String,
    /// Stream each generated task lands in, or `None` for no stream.
    pub stream_id: Option<EntityRef>,
    /// Priority 1..=5, or `None`.
    pub priority: Option<u8>,
    /// Energy facet, or `None`.
    pub energy: Option<Energy>,
    /// Estimate in seconds, or `None` (a zero estimate is none).
    pub estimated_duration_s: Option<u64>,
    /// How long after its plan each generated task is aimed at, or `None`.
    pub target_offset: Option<CivilOffset>,
    /// How long after its plan each generated task must be done, or `None`.
    pub hard_due_offset: Option<CivilOffset>,
    /// The recurrence the cadence field reads.
    pub rrule: RRule,
    /// IANA zone.
    pub timezone: String,
    /// Catch-up policy.
    pub catchup_policy: RoutineCatchupPolicy,
    /// Series end, or `None` when the routine does not stop.
    pub ends_at: Option<SunriseTime>,
    /// The anchor. A `zoned` one is pinned to [`Self::timezone`], whatever
    /// zone it names.
    pub starts_at: SunriseTime,
    /// Shift policy.
    pub shift_policy: ShiftPolicy,
}

/// The routine editor's form, seeded from `stored`.
#[must_use]
pub fn routine_form(stored: &RoutineFields) -> RoutineForm {
    RoutineForm {
        title: stored.template.title.clone(),
        stream_id: stored.template.stream_id,
        priority: stored.template.priority,
        energy: stored.template.energy.clone(),
        estimated_duration_s: stored.template.estimated_duration_s,
        target_offset: stored.template.target_offset.clone(),
        hard_due_offset: stored.template.hard_due_offset.clone(),
        rrule: stored.rrule.clone(),
        timezone: stored.timezone.clone(),
        catchup_policy: stored.catchup_policy.clone(),
        ends_at: stored.ends_at.clone(),
        starts_at: stored.starts_at.clone(),
        shift_policy: stored.shift_policy.clone(),
    }
}

/// `form`, opened on `opened` and saved over `stored`: a field the form left
/// as it opened takes the routine's value now. The patch writes the template
/// whole, so without this a save would put back every field of it another
/// device changed while the editor was open.
#[must_use]
pub fn routine_form_onto(
    form: RoutineForm,
    opened: &RoutineFields,
    stored: &RoutineFields,
) -> RoutineForm {
    fn pick<T: PartialEq>(form: T, opened: &T, stored: T) -> T {
        if form == *opened {
            stored
        } else {
            form
        }
    }
    let (opened, stored) = (routine_form(opened), routine_form(stored));
    RoutineForm {
        title: pick(form.title, &opened.title, stored.title),
        stream_id: pick(form.stream_id, &opened.stream_id, stored.stream_id),
        priority: pick(form.priority, &opened.priority, stored.priority),
        energy: pick(form.energy, &opened.energy, stored.energy),
        estimated_duration_s: pick(
            form.estimated_duration_s,
            &opened.estimated_duration_s,
            stored.estimated_duration_s,
        ),
        target_offset: pick(
            form.target_offset,
            &opened.target_offset,
            stored.target_offset,
        ),
        hard_due_offset: pick(
            form.hard_due_offset,
            &opened.hard_due_offset,
            stored.hard_due_offset,
        ),
        rrule: pick(form.rrule, &opened.rrule, stored.rrule),
        timezone: pick(form.timezone, &opened.timezone, stored.timezone),
        catchup_policy: pick(
            form.catchup_policy,
            &opened.catchup_policy,
            stored.catchup_policy,
        ),
        ends_at: pick(form.ends_at, &opened.ends_at, stored.ends_at),
        starts_at: pick(form.starts_at, &opened.starts_at, stored.starts_at),
        shift_policy: pick(form.shift_policy, &opened.shift_policy, stored.shift_policy),
    }
}

/// The patch the routine editor's `form` makes to `stored`.
///
/// The template is one field in the patch and replaces the whole template,
/// so it is sent only when one of the fields the form shows changed,
/// and it is the stored template with those replaced: contexts, body
/// and the fields a newer build wrote go back as they arrived (ADR-0045 §6).
/// The Apple editor sent the template, the rule, the zone, the policy and the
/// end on every save. `ends_at` is a `SunriseTime` and is compared as the
/// value it is, kind included, so an end the form did not touch keeps its
/// kind, unless the routine is all day: an end at a time then becomes that
/// whole day ([`end_of_series`]). An anchor pinned to the routine's zone moves
/// with it, so a zone change alone sends no anchor.
///
/// # Errors
/// [`EditorError::EmptyTitle`] for a blank title.
pub fn routine_patch(
    stored: &RoutineFields,
    form: &RoutineForm,
) -> Result<RoutinePatch, EditorError> {
    let title = form.title.trim();
    if title.is_empty() {
        return Err(EditorError::EmptyTitle);
    }
    let template = TaskTemplate {
        title: title.to_owned(),
        stream_id: form.stream_id,
        priority: form.priority,
        energy: form.energy.clone(),
        estimated_duration_s: form.estimated_duration_s.filter(|s| *s > 0),
        target_offset: form.target_offset.clone(),
        hard_due_offset: form.hard_due_offset.clone(),
        ..stored.template.clone()
    };
    let pinned = |anchor: &SunriseTime| match anchor {
        SunriseTime::Zoned { civil, .. } => SunriseTime::zoned(*civil, form.timezone.clone()),
        other => other.clone(),
    };
    let starts_at = pinned(&form.starts_at);
    let ends_at = form
        .ends_at
        .clone()
        .map(|end| end_of_series(&starts_at, end, &form.timezone));
    Ok(RoutinePatch {
        starts_at: (starts_at != pinned(&stored.starts_at)).then_some(starts_at),
        shift_policy: (form.shift_policy != stored.shift_policy).then(|| form.shift_policy.clone()),
        template: (template != stored.template).then_some(template),
        rrule: (form.rrule != stored.rrule).then(|| form.rrule.clone()),
        timezone: (form.timezone != stored.timezone).then(|| form.timezone.clone()),
        catchup_policy: (form.catchup_policy != stored.catchup_policy)
            .then(|| form.catchup_policy.clone()),
        ends_at: changed(stored.ends_at.as_ref(), ends_at),
        ..RoutinePatch::default()
    })
}

/// `None` when `next` is `stored`, else the domain's set-or-clear.
#[allow(clippy::option_option)]
fn changed<T: PartialEq>(stored: Option<&T>, next: Option<T>) -> Option<Option<T>> {
    (stored != next.as_ref()).then_some(next)
}

#[cfg(test)]
mod routine_tests;
#[cfg(test)]
mod series_tests;
#[cfg(test)]
mod tests;
