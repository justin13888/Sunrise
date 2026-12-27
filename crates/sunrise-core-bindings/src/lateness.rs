//! Lateness and the ADR-0047 Today across the seam (#334).
//!
//! A client renders what these carry and never decides any of it: the core
//! reads each task's lateness for the reader now, in the reader's zone, on
//! the vault's planner days (`sunrise_domain::lateness`), and groups Today
//! from it. Every enum here is new, so no shipped Swift switches over one.

use crate::day_schedule::DayScheduleItem;
use crate::dto::{TaskItem, TimeValue};
use crate::vocab::RelativeDay;
use sunrise_client_core::vocab;
use sunrise_core::{TaskLateness, TodayRow, TriageRow};
use sunrise_domain::{
    deadline_day, planned_day, DaySchedule, DeferTarget, Lateness, LatenessState, SunriseTime,
    TaskState, TodayGroup, TodayRowDeadline, TriageAction,
};
use sunrise_id::EntityRef;

/// See [`sunrise_domain::Lateness`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum LatenessKind {
    /// The hard deadline has been missed.
    LateHard,
    /// The soft deadline has been missed, and the hard one has not.
    LateSoft,
    /// No deadline, and untouched for `stale_after_days` planner days.
    Stale,
    /// None of the above.
    OnTrack,
}

impl From<Lateness> for LatenessKind {
    fn from(l: Lateness) -> Self {
        match l {
            Lateness::LateHard => Self::LateHard,
            Lateness::LateSoft => Self::LateSoft,
            Lateness::Stale => Self::Stale,
            Lateness::OnTrack => Self::OnTrack,
        }
    }
}

/// See [`sunrise_domain::LatenessState`]: the state, and when it began.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct LatenessItem {
    /// The state.
    pub state: LatenessKind,
    /// When it began: the missed deadline, or the start of the planner day
    /// the task turned stale on. None when on track.
    pub since: Option<jiff::Timestamp>,
}

impl From<&LatenessState> for LatenessItem {
    fn from(l: &LatenessState) -> Self {
        Self {
            state: l.state.into(),
            since: l.since,
        }
    }
}

/// See [`sunrise_domain::TodayGroup`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum TodayGroupItem {
    /// Planned for today.
    Planned,
    /// Planned for an earlier day and not late: carried over, never rolled.
    CarriedOver,
    /// A deadline falls today and the task is not planned for today.
    DueToday,
    /// Late, soft or hard. Folded by default.
    Late,
}

impl From<TodayGroup> for TodayGroupItem {
    fn from(g: TodayGroup) -> Self {
        match g {
            TodayGroup::Planned => Self::Planned,
            TodayGroup::CarriedOver => Self::CarriedOver,
            TodayGroup::DueToday => Self::DueToday,
            TodayGroup::Late => Self::Late,
        }
    }
}

/// See [`sunrise_domain::TodayRowDeadline`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum TodayDeadlineItem {
    /// The hard deadline falls today.
    Hard,
    /// Only the soft deadline does.
    Target,
}

impl From<TodayRowDeadline> for TodayDeadlineItem {
    fn from(d: TodayRowDeadline) -> Self {
        match d {
            TodayRowDeadline::Hard => Self::Hard,
            TodayRowDeadline::Target => Self::Target,
        }
    }
}

/// One row of `CoreQuery.todayView`.
#[derive(Debug, Clone, uniffi::Record)]
pub struct TodayRowItem {
    /// The task.
    pub task: TaskItem,
    /// Its group.
    pub group: TodayGroupItem,
    /// For `dueToday`, which deadline falls today.
    pub deadline: Option<TodayDeadlineItem>,
    /// Its lateness for the reader now.
    pub lateness: LatenessItem,
}

impl From<&TodayRow> for TodayRowItem {
    fn from(r: &TodayRow) -> Self {
        Self {
            task: TaskItem::from(&r.task),
            group: r.group.into(),
            deadline: r.deadline.map(Into::into),
            lateness: LatenessItem::from(&r.lateness),
        }
    }
}

/// One row of `CoreQuery.lateness`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct TaskLatenessItem {
    /// The task.
    pub task: EntityRef,
    /// Its lateness for the reader now.
    pub lateness: LatenessItem,
}

impl From<&TaskLateness> for TaskLatenessItem {
    fn from(r: &TaskLateness) -> Self {
        Self {
            task: r.task,
            lateness: LatenessItem::from(&r.lateness),
        }
    }
}

/// The days a task's row names, in planner days. See
/// [`sunrise_domain::planned_day`] and [`sunrise_domain::deadline_day`].
#[derive(Debug, Clone, uniffi::Record)]
pub struct TaskDaysItem {
    /// The plan's day, and whether it has passed.
    pub scheduled: Option<RelativeDay>,
    /// The target's day, and whether the core reads it as missed.
    pub target: Option<RelativeDay>,
    /// The deadline's day, and whether the core reads it as missed.
    pub due: Option<RelativeDay>,
}

/// What [`task_days`] reads of a task. Not the task itself: a row asks on
/// every redraw, and a task carries its note.
#[derive(Debug, Clone, uniffi::Record)]
pub struct TaskDatesItem {
    /// `planned_at`.
    pub scheduled_at: Option<TimeValue>,
    /// `target_at`.
    pub target_at: Option<TimeValue>,
    /// `hard_due_at`.
    pub due_at: Option<TimeValue>,
    /// Lifecycle state.
    pub state: TaskState,
    /// Archived.
    pub archived: bool,
    /// Tombstoned.
    pub deleted: bool,
}

/// The days a row names for `task`, for a reader in `tz` at `now_ms` on the
/// vault's `schedule` (`CoreQuery.daySchedule`).
#[uniffi::export]
#[must_use]
#[allow(clippy::needless_pass_by_value)] // UniFFI hands over owned values.
pub fn task_days(
    task: TaskDatesItem,
    now_ms: u64,
    tz: String,
    schedule: DayScheduleItem,
) -> TaskDaysItem {
    let (now, tz) = (vocab::instant_at(now_ms), vocab::zone_or_utc(&tz));
    let schedule = DaySchedule::from(&schedule);
    // `Task::is_open`, which a client holds no `Task` to ask.
    let open = !task.archived
        && !task.deleted
        && matches!(
            task.state.effective(),
            TaskState::Todo | TaskState::InProgress
        );
    let word = |(text, is_past)| RelativeDay { text, is_past };
    let deadline = |at: TimeValue| {
        word(deadline_day(
            &SunriseTime::from(at),
            open,
            now,
            &tz,
            &schedule,
        ))
    };
    TaskDaysItem {
        scheduled: task
            .scheduled_at
            .map(|at| word(planned_day(&SunriseTime::from(at), now, &tz, &schedule))),
        target: task.target_at.map(deadline),
        due: task.due_at.map(deadline),
    }
}

/// One row of `CoreQuery.triage`.
#[derive(Debug, Clone, uniffi::Record)]
pub struct TriageRowItem {
    /// The task.
    pub task: TaskItem,
    /// Why it needs a decision, and since when.
    pub lateness: LatenessItem,
    /// Whether its plan breaks a `hard` scheduling constraint for the reader
    /// now, recomputed on every read in the reader's zone (#1084).
    pub hard_violation: bool,
    /// Whether `TriageActionIn.NeverStale` can take it out of the queue: it
    /// has no target and no deadline.
    pub can_exempt: bool,
}

impl From<&TriageRow> for TriageRowItem {
    fn from(r: &TriageRow) -> Self {
        Self {
            task: TaskItem::from(&r.task),
            lateness: LatenessItem::from(&r.lateness),
            hard_violation: r.hard_violation,
            can_exempt: sunrise_domain::can_exempt(&r.task),
        }
    }
}

/// See [`sunrise_domain::TriageAction`].
#[derive(Debug, Clone, uniffi::Enum)]
pub enum TriageActionIn {
    /// Move the plan to `to`, of the kind given, and count the deferral.
    DeferTo {
        /// Where to.
        to: TimeValue,
    },
    /// Move the plan to the next free slot, which the core resolves.
    DeferToNextFreeSlot,
    /// Done, at this past instant or on this past date.
    AlreadyDone {
        /// When the work was done.
        completed_at: TimeValue,
    },
    /// Cancelled, with an optional reason (512 characters at most).
    Drop {
        /// Why.
        reason: Option<String>,
    },
    /// Keep as it is until the next lateness transition.
    Keep,
    /// Never ask about it for lying untouched again (#1473). Refused for a
    /// task with a target or a deadline: offer it where
    /// [`TriageRowItem::can_exempt`] says so.
    NeverStale,
}

impl From<TriageActionIn> for TriageAction {
    fn from(a: TriageActionIn) -> Self {
        match a {
            TriageActionIn::DeferTo { to } => Self::Defer {
                to: DeferTarget::At(SunriseTime::from(to)),
            },
            TriageActionIn::DeferToNextFreeSlot => Self::Defer {
                to: DeferTarget::NextFreeSlot,
            },
            TriageActionIn::AlreadyDone { completed_at } => Self::AlreadyDone {
                completed_at: SunriseTime::from(completed_at),
            },
            TriageActionIn::Drop { reason } => Self::Drop { reason },
            TriageActionIn::Keep => Self::Keep,
            TriageActionIn::NeverStale => Self::NeverStale,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_state_and_group_lifts_to_its_own_case() {
        for l in Lateness::ALL {
            let lifted = LatenessKind::from(l);
            let back = match lifted {
                LatenessKind::LateHard => Lateness::LateHard,
                LatenessKind::LateSoft => Lateness::LateSoft,
                LatenessKind::Stale => Lateness::Stale,
                LatenessKind::OnTrack => Lateness::OnTrack,
            };
            assert_eq!(back, l);
        }
        let since = jiff::Timestamp::UNIX_EPOCH;
        let item = LatenessItem::from(&LatenessState {
            state: Lateness::Stale,
            since: Some(since),
        });
        assert_eq!(item.state, LatenessKind::Stale);
        assert_eq!(item.since, Some(since));
        assert_eq!(
            TodayGroupItem::from(TodayGroup::CarriedOver),
            TodayGroupItem::CarriedOver
        );
        assert_eq!(
            TodayGroupItem::from(TodayGroup::Planned),
            TodayGroupItem::Planned
        );
        assert_eq!(
            TodayGroupItem::from(TodayGroup::DueToday),
            TodayGroupItem::DueToday
        );
        assert_eq!(TodayGroupItem::from(TodayGroup::Late), TodayGroupItem::Late);
        assert_eq!(
            TodayDeadlineItem::from(TodayRowDeadline::Target),
            TodayDeadlineItem::Target
        );
        assert_eq!(
            TodayDeadlineItem::from(TodayRowDeadline::Hard),
            TodayDeadlineItem::Hard
        );
    }
}
