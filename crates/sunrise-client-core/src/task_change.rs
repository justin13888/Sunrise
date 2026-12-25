//! What a row's action does to the tasks it acts on, what a "Schedule…" sheet
//! opens on, and where a capture went that its list does not show.
//!
//! One vocabulary for every list and brief of every client, so an action
//! means the same write in each: one [`Command::BulkTasks`], so a selection
//! changes whole or not at all, and one step to undo. Where a task lands in
//! time is [`crate::schedule`]'s answer.

use jiff::tz::TimeZone;
use jiff::Timestamp;
use sunrise_core::{BulkTaskAction, BulkTaskItem, Command};
use sunrise_domain::{SnoozeSpan, SunriseTime, TaskPatch, TaskState};
use sunrise_id::EntityRef;

use crate::civil::{CivilError, TimeKind};
use crate::schedule::{deferred_to, scheduled_at, snoozed_to};

/// One action, whatever it is made on.
#[derive(Debug, Clone)]
pub enum TaskChange {
    /// Done.
    Complete,
    /// Not done after all. Completing has no inverse command of its own.
    Reopen,
    /// Put off to this many days from today: [`deferred_to`].
    DeferBy(i32),
    /// A reminder's and a brief's "not now": [`snoozed_to`]. A deferral too.
    Snooze(SnoozeSpan),
    /// Planned for a time, or, with none picked, for its day. Not a deferral:
    /// being pushed out four times is a fact about a task worth surfacing, and
    /// picking a date for the first time is not.
    Schedule {
        /// The moment picked.
        at_ms: i64,
        /// Whether a time of day was picked, or only the day.
        has_time: bool,
    },
    /// Into another stream, or, with none, out of the one it is in.
    Move(Option<EntityRef>),
    /// An editor's changes.
    Edit(Box<TaskPatch>),
    /// Deleted.
    Delete,
}

impl TaskChange {
    /// What this does to one task planned at `plan`.
    ///
    /// # Errors
    /// A [`CivilError`] when the new plan falls off the calendar.
    pub fn action(
        &self,
        plan: Option<&SunriseTime>,
        now: Timestamp,
        reader: &TimeZone,
    ) -> Result<BulkTaskAction, CivilError> {
        let patch = |patch: TaskPatch| BulkTaskAction::Update(Box::new(patch));
        Ok(match self {
            Self::Complete => BulkTaskAction::Complete,
            Self::Delete => BulkTaskAction::Delete,
            Self::Edit(edit) => BulkTaskAction::Update(edit.clone()),
            Self::DeferBy(days) => {
                BulkTaskAction::DeferTo(deferred_to(plan, (*days).max(1), now, reader)?)
            }
            Self::Snooze(span) => BulkTaskAction::DeferTo(snoozed_to(plan, *span, now, reader)?),
            Self::Reopen => patch(TaskPatch {
                state: Some(TaskState::Todo),
                ..TaskPatch::default()
            }),
            Self::Schedule { at_ms, has_time } => {
                let kind = (!has_time).then_some(TimeKind::AllDay);
                patch(TaskPatch {
                    planned_at: Some(Some(scheduled_at(*at_ms, kind, reader)?)),
                    ..TaskPatch::default()
                })
            }
            Self::Move(stream) => patch(TaskPatch {
                stream_id: Some(*stream),
                ..TaskPatch::default()
            }),
        })
    }

    /// This change to every task in `tasks`, each named with its plan, as one
    /// command.
    ///
    /// # Errors
    /// What [`Self::action`] raises for any of them; no task is changed then.
    pub fn command(
        &self,
        tasks: impl IntoIterator<Item = (EntityRef, Option<SunriseTime>)>,
        now: Timestamp,
        reader: &TimeZone,
    ) -> Result<Command, CivilError> {
        tasks
            .into_iter()
            .map(|(id, plan)| {
                let action = self.action(plan.as_ref(), now, reader)?;
                Ok(BulkTaskItem { id, action })
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Command::BulkTasks)
    }
}

/// What a "Schedule…" sheet shows, and what was picked in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulePick {
    /// The moment.
    pub at: Timestamp,
    /// Whether the plan has a time of day.
    pub has_time: bool,
}

/// What a "Schedule…" sheet opens on for tasks planned at `plans`.
///
/// One task's own plan, so picking another day keeps the time it had, and an
/// all-day plan stays one. A plan on a day already gone is offered for today.
/// For several tasks, or one with no plan: now, with no time.
#[must_use]
pub fn schedule_pick(
    plans: &[Option<SunriseTime>],
    now: Timestamp,
    reader: &TimeZone,
) -> SchedulePick {
    let unplanned = SchedulePick {
        at: now,
        has_time: false,
    };
    let [Some(plan)] = plans else {
        return unplanned;
    };
    let Some(at) = plan.resolve_in(reader).filter(|_| !plan.is_unknown()) else {
        return unplanned;
    };
    let today = now.to_zoned(reader.clone()).date();
    let civil = at.to_zoned(reader.clone()).datetime();
    let at = if civil.date() < today {
        today
            .to_datetime(civil.time())
            .to_zoned(reader.clone())
            .map_or(now, |z| z.timestamp())
    } else {
        at
    };
    SchedulePick {
        at,
        has_time: !matches!(plan, SunriseTime::AllDay { .. }),
    }
}

/// Where a captured task is, for a list that does not show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureLanding {
    /// In this stream.
    Stream(EntityRef),
    /// Planned for, aimed at or due at this time.
    Day(SunriseTime),
    /// In no stream, on no day.
    Inbox,
}

/// What to say about a task captured into a list that does not show it.
///
/// What took it off the screen: from a stream's list, another stream; from
/// any other, its day; else the stream it is in, or the Inbox.
#[must_use]
pub fn capture_landing(
    stream: Option<EntityRef>,
    [planned, target, due]: [Option<SunriseTime>; 3],
    from_stream_list: bool,
) -> CaptureLanding {
    let day = planned.or(target).or(due).map(CaptureLanding::Day);
    let stream = stream.map(CaptureLanding::Stream);
    let landing = if from_stream_list {
        stream.or(day)
    } else {
        day.or(stream)
    };
    landing.unwrap_or(CaptureLanding::Inbox)
}

#[cfg(test)]
mod tests;
