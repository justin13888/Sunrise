//! Row actions, the "Schedule…" sheet and where a capture went, over
//! [`sunrise_client_core::task_change`].

use sunrise_client_core::task_change as core;
use sunrise_domain::{SnoozeSpan, SunriseTime};
use sunrise_id::EntityRef;

use crate::client::{UndoRefusal, UndoableOutcome};
use crate::dto::{CommandOutcome, TaskEdit, TaskItem, TimeValue};
use crate::editing::{civil_error, now, zone};
use crate::{BindingError, SunriseCore};

/// See [`core::TaskChange`].
// Boxing `edit` is not something UniFFI can carry; one is made per action.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, uniffi::Enum)]
pub enum TaskChange {
    /// Done.
    Complete,
    /// Not done after all.
    Reopen,
    /// Put off to this many days from today, keeping the time and the kind.
    DeferBy {
        /// At least one.
        days: i32,
    },
    /// Put off by a reminder's or a brief's span.
    Snooze {
        /// How far.
        span: SnoozeSpan,
    },
    /// Planned for a time, or, with none picked, for its day.
    Schedule {
        /// The moment picked, epoch ms.
        at_ms: i64,
        /// Whether a time of day was picked.
        has_time: bool,
    },
    /// Into another stream; the legacy Inbox id is none.
    Move {
        /// Where to.
        stream: EntityRef,
    },
    /// An editor's changes.
    Edit {
        /// The fields.
        edit: TaskEdit,
    },
    /// Deleted.
    Delete,
}

impl From<TaskChange> for core::TaskChange {
    fn from(c: TaskChange) -> Self {
        match c {
            TaskChange::Complete => Self::Complete,
            TaskChange::Reopen => Self::Reopen,
            TaskChange::DeferBy { days } => Self::DeferBy(days),
            TaskChange::Snooze { span } => Self::Snooze(span),
            TaskChange::Schedule { at_ms, has_time } => Self::Schedule { at_ms, has_time },
            TaskChange::Move { stream } => Self::Move(sunrise_domain::home_stream(Some(stream))),
            TaskChange::Edit { edit } => Self::Edit(Box::new(edit.into())),
            TaskChange::Delete => Self::Delete,
        }
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl SunriseCore {
    /// Make one change to every task in `tasks`, or, when the core refuses
    /// one, to none, and record how to reverse it as one step.
    ///
    /// `label` is what the Undo item says, as for
    /// [`SunriseCore::submit_undoable`]. `tz` is the reader's zone, which the
    /// day a deferral or a schedule means is counted in.
    ///
    /// # Errors
    /// [`BindingError::BadTime`] for an unknown zone or a plan that falls off
    /// the calendar, and what [`SunriseCore::submit`] raises.
    pub async fn change_tasks(
        &self,
        change: TaskChange,
        tasks: Vec<TaskItem>,
        tz: String,
        label: String,
    ) -> Result<UndoableOutcome, BindingError> {
        let plans = tasks
            .into_iter()
            .map(|t| (t.id, t.scheduled_at.map(SunriseTime::from)));
        let command = core::TaskChange::from(change)
            .command(plans, now(self.now_ms())?, &zone(&tz)?)
            .map_err(civil_error)?;
        let (res, not_undoable) = self.undo.submit(&self.inner, command, label).await?;
        Ok(UndoableOutcome {
            outcome: CommandOutcome::from(&res),
            not_undoable: not_undoable.map(UndoRefusal::from),
        })
    }
}

/// See [`core::SchedulePick`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SchedulePick {
    /// The moment, epoch ms.
    pub at_ms: i64,
    /// Whether the plan has a time of day.
    pub has_time: bool,
}

/// What a "Schedule…" sheet opens on for `tasks`. See [`core::schedule_pick`].
#[uniffi::export]
pub fn schedule_pick(
    tasks: Vec<TaskItem>,
    now_ms: u64,
    tz: String,
) -> Result<SchedulePick, BindingError> {
    let plans: Vec<_> = tasks
        .into_iter()
        .map(|t| t.scheduled_at.map(SunriseTime::from))
        .collect();
    let pick = core::schedule_pick(&plans, now(now_ms)?, &zone(&tz)?);
    Ok(SchedulePick {
        at_ms: pick.at.as_millisecond(),
        has_time: pick.has_time,
    })
}

/// See [`core::CaptureLanding`].
#[derive(Debug, Clone, uniffi::Enum)]
pub enum CaptureLanding {
    /// In this stream.
    Stream {
        /// Which.
        id: EntityRef,
    },
    /// Planned for, aimed at or due at this time.
    Day {
        /// When.
        at: TimeValue,
    },
    /// In no stream, on no day.
    Inbox,
}

/// Where a captured task is, for a list that does not show it. See
/// [`core::capture_landing`].
#[uniffi::export]
#[must_use]
pub fn capture_landing(task: TaskItem, from_stream_list: bool) -> CaptureLanding {
    let times = [task.scheduled_at, task.target_at, task.due_at];
    let landing = core::capture_landing(
        sunrise_domain::home_stream(Some(task.stream_id)),
        times.map(|t| t.map(SunriseTime::from)),
        from_stream_list,
    );
    match landing {
        core::CaptureLanding::Stream(id) => CaptureLanding::Stream { id },
        core::CaptureLanding::Day(at) => CaptureLanding::Day {
            at: TimeValue::from(&at),
        },
        core::CaptureLanding::Inbox => CaptureLanding::Inbox,
    }
}
