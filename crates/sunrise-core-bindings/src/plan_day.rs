//! "Plan My Day" across the seam (`docs/08-features/planner.md` §Plan My
//! Day): which tasks the day takes, and why a listed one was given no time.
//!
//! The core chooses the tasks and the planner places them; a client lists
//! what this says, less what the user took out and with what they added.

use crate::dto::TaskItem;
use crate::lateness::TodayGroupItem;
use sunrise_core::{DayToPlan, TaskToPlan};
use sunrise_domain::planner::{PlanUnplaced, UnplacedReason};
use sunrise_id::EntityRef;

/// One task of [`DayToPlanItem`].
#[derive(Debug, Clone, uniffi::Record)]
pub struct TaskToPlanItem {
    /// The task.
    pub task: TaskItem,
    /// Why it is planned; None for an undated one.
    pub why: Option<TodayGroupItem>,
    /// The names of the places it has to be done at, any of which will do.
    /// Shown, and never used to place it.
    pub places: Vec<String>,
}

impl From<&TaskToPlan> for TaskToPlanItem {
    fn from(t: &TaskToPlan) -> Self {
        Self {
            task: TaskItem::from(&t.task),
            why: t.why.map(Into::into),
            places: t.places.clone(),
        }
    }
}

/// `CoreQuery.dayToPlan`. See [`sunrise_core::DayToPlan`].
#[derive(Debug, Clone, uniffi::Record)]
pub struct DayToPlanItem {
    /// The reader's planner day now: the day to place them in.
    pub date: jiff::civil::Date,
    /// The tasks to place, in Today's order.
    pub tasks: Vec<TaskToPlanItem>,
    /// The day's tasks the shift in force sets aside, in Today's order: never
    /// placed unless the user takes them in.
    pub paused: Vec<TaskToPlanItem>,
    /// That shift's name; None where `paused` is empty.
    pub paused_for: Option<String>,
    /// The open tasks with no date, newest first: to add from, and never
    /// placed unless added.
    pub undated: Vec<TaskToPlanItem>,
}

impl From<&DayToPlan> for DayToPlanItem {
    fn from(d: &DayToPlan) -> Self {
        Self {
            date: d.date,
            tasks: d.tasks.iter().map(Into::into).collect(),
            paused: d.paused.iter().map(Into::into).collect(),
            paused_for: d.paused_for.clone(),
            undated: d.undated.iter().map(Into::into).collect(),
        }
    }
}

/// Why a listed task was given no time. See
/// [`sunrise_domain::planner::UnplacedReason`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum UnplacedReasonItem {
    /// No free time long enough.
    NoRoom,
    /// Free time only after its deadline.
    PastDeadline,
    /// Free time only where its own limits forbid it.
    Constraint,
    /// The task it waits on is not done and has no time ahead.
    WaitsOn {
        /// That task.
        task: EntityRef,
    },
    /// Already planned for after the days being filled.
    PlannedLater,
    /// The plan was too large to reach it.
    NotSearched,
}

/// A listed task given no time: it stays as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct PlanUnplacedItem {
    /// The task.
    pub item: EntityRef,
    /// Why.
    pub reason: UnplacedReasonItem,
}

impl From<&PlanUnplaced> for PlanUnplacedItem {
    fn from(u: &PlanUnplaced) -> Self {
        Self {
            item: u.item,
            reason: match u.reason {
                UnplacedReason::NoRoom => UnplacedReasonItem::NoRoom,
                UnplacedReason::PastDeadline => UnplacedReasonItem::PastDeadline,
                UnplacedReason::Constraint => UnplacedReasonItem::Constraint,
                UnplacedReason::WaitsOn(task) => UnplacedReasonItem::WaitsOn { task },
                UnplacedReason::PlannedLater => UnplacedReasonItem::PlannedLater,
                UnplacedReason::NotSearched => UnplacedReasonItem::NotSearched,
            },
        }
    }
}
