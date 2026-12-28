//! What a task row and a calendar block show and offer, lowered onto UniFFI:
//! [`sunrise_client_core::task_row`] and
//! [`sunrise_client_core::calendar::chip`]. Codes cross; each client words
//! them.
//!
//! The row's action enum is [`TaskRowAction`], its chip [`TaskRowChip`], and
//! the block's label [`BlockChipLabel`]: the client-core names (`RowAction`,
//! `RowChip`, `ChipLabel`) are too general for the module the generated Swift
//! is compiled into.

use sunrise_client_core::calendar::chip::{self, ChipMark};
use sunrise_client_core::task_row::{self, RowAction, RowChip, RowDay, RowFacts, RowSpoken};

/// A worded day. See [`sunrise_client_core::task_row::RowDay`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TaskRowDay {
    /// The words.
    pub text: String,
    /// Whether it has passed.
    pub is_past: bool,
}

/// What a row knows about its task. See
/// [`sunrise_client_core::task_row::RowFacts`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TaskRowFacts {
    /// Done or cancelled.
    pub is_done: bool,
    /// 1 is highest.
    pub priority: Option<u8>,
    /// Waiting on a task that is still open.
    pub is_blocked: bool,
    /// A `hard` place requirement known unmet here.
    pub not_actionable_here: bool,
    /// The stream's name.
    pub stream: Option<String>,
    /// The contexts' names.
    pub contexts: Vec<String>,
    /// The day it is aimed for, which is not a deadline.
    pub target: Option<TaskRowDay>,
    /// When it is due.
    pub due: Option<TaskRowDay>,
    /// When it is scheduled.
    pub scheduled: Option<TaskRowDay>,
    /// The estimate's words.
    pub estimate: Option<String>,
    /// The energy's words.
    pub energy: Option<String>,
    /// The constraints' summary.
    pub constraints: Option<String>,
    /// How many times it was pushed out.
    pub deferrals: i64,
    /// How many files it has.
    pub attachments: u32,
}

impl From<TaskRowFacts> for RowFacts {
    fn from(f: TaskRowFacts) -> Self {
        let day = |d: TaskRowDay| RowDay {
            text: d.text,
            is_past: d.is_past,
        };
        Self {
            is_done: f.is_done,
            priority: f.priority,
            is_blocked: f.is_blocked,
            not_actionable_here: f.not_actionable_here,
            stream: f.stream,
            contexts: f.contexts,
            target: f.target.map(day),
            due: f.due.map(day),
            scheduled: f.scheduled.map(day),
            estimate: f.estimate,
            energy: f.energy,
            constraints: f.constraints,
            deferrals: f.deferrals,
            attachments: f.attachments,
        }
    }
}

/// One chip under a row's title. See
/// [`sunrise_client_core::task_row::RowChip`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum TaskRowChip {
    /// "Not actionable here".
    NotActionableHere,
    /// The stream.
    Stream {
        /// Its name.
        name: String,
    },
    /// A context.
    Context {
        /// Its name.
        name: String,
    },
    /// The day it is aimed for.
    Target {
        /// The day's words.
        text: String,
        /// Drawn late.
        late: bool,
    },
    /// When it is due.
    Due {
        /// The day's words.
        text: String,
        /// Drawn late.
        late: bool,
    },
    /// When it is scheduled.
    Scheduled {
        /// The day's words.
        text: String,
        /// Drawn late.
        late: bool,
    },
    /// The estimate.
    Estimate {
        /// Its words.
        text: String,
    },
    /// The energy.
    Energy {
        /// Its words.
        text: String,
    },
    /// The constraints.
    Constraints {
        /// Their summary.
        text: String,
    },
    /// Pushed out `count` times.
    Deferred {
        /// How many.
        count: u32,
    },
}

impl From<RowChip> for TaskRowChip {
    fn from(c: RowChip) -> Self {
        match c {
            RowChip::NotActionableHere => Self::NotActionableHere,
            RowChip::Stream { name } => Self::Stream { name },
            RowChip::Context { name } => Self::Context { name },
            RowChip::Target { text, late } => Self::Target { text, late },
            RowChip::Due { text, late } => Self::Due { text, late },
            RowChip::Scheduled { text, late } => Self::Scheduled { text, late },
            RowChip::Estimate { text } => Self::Estimate { text },
            RowChip::Energy { text } => Self::Energy { text },
            RowChip::Constraints { text } => Self::Constraints { text },
            RowChip::Deferred { count } => Self::Deferred { count },
        }
    }
}

impl From<TaskRowChip> for RowChip {
    fn from(c: TaskRowChip) -> Self {
        match c {
            TaskRowChip::NotActionableHere => Self::NotActionableHere,
            TaskRowChip::Stream { name } => Self::Stream { name },
            TaskRowChip::Context { name } => Self::Context { name },
            TaskRowChip::Target { text, late } => Self::Target { text, late },
            TaskRowChip::Due { text, late } => Self::Due { text, late },
            TaskRowChip::Scheduled { text, late } => Self::Scheduled { text, late },
            TaskRowChip::Estimate { text } => Self::Estimate { text },
            TaskRowChip::Energy { text } => Self::Energy { text },
            TaskRowChip::Constraints { text } => Self::Constraints { text },
            TaskRowChip::Deferred { count } => Self::Deferred { count },
        }
    }
}

/// One part of what a row's accessibility element reads. See
/// [`sunrise_client_core::task_row::RowSpoken`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum TaskRowSpoken {
    /// Ticked into a multi-selection.
    Selected,
    /// Done.
    Completed,
    /// Its priority.
    Priority {
        /// 1 is highest.
        priority: u8,
    },
    /// Waiting on another task.
    Waiting,
    /// It has files.
    Attachments {
        /// How many.
        count: u32,
    },
    /// A chip, as drawn.
    Chip {
        /// The chip.
        chip: TaskRowChip,
    },
}

impl From<RowSpoken> for TaskRowSpoken {
    fn from(s: RowSpoken) -> Self {
        match s {
            RowSpoken::Selected => Self::Selected,
            RowSpoken::Completed => Self::Completed,
            RowSpoken::Priority { priority } => Self::Priority { priority },
            RowSpoken::Waiting => Self::Waiting,
            RowSpoken::Attachments { count } => Self::Attachments { count },
            RowSpoken::Chip { chip } => Self::Chip { chip: chip.into() },
        }
    }
}

/// An accessibility action on a task row. See
/// [`sunrise_client_core::task_row::RowAction`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum TaskRowAction {
    /// Complete an open task.
    Complete,
    /// Reopen a done or cancelled one.
    Reopen,
    /// Defer to tomorrow.
    DeferTomorrow,
    /// Schedule it.
    Schedule,
    /// Move it to another stream.
    Move,
    /// Take it out of the Inbox with no stream and no date.
    KeepWithoutStream,
}

impl From<RowAction> for TaskRowAction {
    fn from(a: RowAction) -> Self {
        match a {
            RowAction::Complete => Self::Complete,
            RowAction::Reopen => Self::Reopen,
            RowAction::DeferTomorrow => Self::DeferTomorrow,
            RowAction::Schedule => Self::Schedule,
            RowAction::Move => Self::Move,
            RowAction::KeepWithoutStream => Self::KeepWithoutStream,
        }
    }
}

/// The chips a row draws, in order.
#[uniffi::export]
#[must_use]
pub fn task_row_chips(facts: TaskRowFacts) -> Vec<TaskRowChip> {
    task_row::row_chips(&facts.into())
        .into_iter()
        .map(Into::into)
        .collect()
}

/// Whether `chip` is drawn late.
#[uniffi::export]
#[must_use]
pub fn task_row_chip_is_late(chip: TaskRowChip) -> bool {
    RowChip::from(chip).is_late()
}

/// What a row's accessibility element reads after its title, in order.
#[uniffi::export]
#[must_use]
pub fn task_row_spoken(facts: TaskRowFacts, is_ticked: bool) -> Vec<TaskRowSpoken> {
    task_row::row_spoken(&facts.into(), is_ticked)
        .into_iter()
        .map(Into::into)
        .collect()
}

/// The actions a row offers, in the menu's order; none when the vault's edit
/// gate locks tasks.
#[uniffi::export]
#[must_use]
pub fn task_row_actions(is_done: bool, in_inbox: bool, editable: bool) -> Vec<TaskRowAction> {
    task_row::row_actions(is_done, in_inbox, editable)
        .into_iter()
        .map(Into::into)
        .collect()
}

/// See [`sunrise_client_core::calendar::chip::ChipMark`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum BlockChipMark {
    /// A solid edge.
    Fixed,
    /// A dashed edge.
    Flexible,
    /// One event of a repeating block.
    Repeats,
}

impl From<ChipMark> for BlockChipMark {
    fn from(m: ChipMark) -> Self {
        match m {
            ChipMark::Fixed => Self::Fixed,
            ChipMark::Flexible => Self::Flexible,
            ChipMark::Repeats => Self::Repeats,
        }
    }
}

/// A block's label, as parts. See
/// [`sunrise_client_core::calendar::chip::ChipLabel`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BlockChipLabel {
    /// The title; absent reads as an untitled block.
    pub title: Option<String>,
    /// The stream's name; absent is left out.
    pub stream: Option<String>,
    /// The edge and glyphs, in reading order.
    pub marks: Vec<BlockChipMark>,
}

/// The label of a block.
#[uniffi::export]
#[must_use]
pub fn block_chip_label(
    title: Option<String>,
    stream: Option<String>,
    is_fixed: bool,
    recurs: bool,
) -> BlockChipLabel {
    let label = chip::chip_label(title.as_deref(), stream.as_deref(), is_fixed, recurs);
    BlockChipLabel {
        title: label.title,
        stream: label.stream,
        marks: label.marks.into_iter().map(Into::into).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_crosses_as_its_chips_marks_and_actions() {
        let facts = TaskRowFacts {
            is_done: true,
            priority: Some(2),
            is_blocked: false,
            not_actionable_here: true,
            stream: None,
            contexts: vec!["errands".into()],
            due: None,
            target: None,
            scheduled: Some(TaskRowDay {
                text: "yesterday".into(),
                is_past: true,
            }),
            estimate: None,
            energy: None,
            constraints: None,
            deferrals: 2,
            attachments: 3,
        };
        let chips = task_row_chips(facts.clone());
        assert_eq!(
            chips,
            vec![
                TaskRowChip::NotActionableHere,
                TaskRowChip::Context {
                    name: "errands".into()
                },
                TaskRowChip::Scheduled {
                    text: "yesterday".into(),
                    late: true
                },
                TaskRowChip::Deferred { count: 2 },
            ]
        );
        assert!(task_row_chip_is_late(chips[0].clone()));
        assert!(!task_row_chip_is_late(chips[1].clone()));
        let spoken = task_row_spoken(facts, false);
        assert_eq!(spoken[0], TaskRowSpoken::Completed);
        assert_eq!(spoken[1], TaskRowSpoken::Priority { priority: 2 });
        assert_eq!(spoken[2], TaskRowSpoken::Attachments { count: 3 });
        assert_eq!(spoken.len(), 7);
        assert_eq!(
            task_row_actions(true, false, true)[0],
            TaskRowAction::Reopen
        );
        assert!(task_row_actions(false, true, false).is_empty());
    }

    #[test]
    fn a_block_label_crosses_as_its_parts() {
        let label = block_chip_label(Some(String::new()), Some("Work".into()), false, true);
        assert_eq!(label.title, None);
        assert_eq!(label.stream.as_deref(), Some("Work"));
        assert_eq!(
            label.marks,
            vec![BlockChipMark::Flexible, BlockChipMark::Repeats]
        );
    }
}
