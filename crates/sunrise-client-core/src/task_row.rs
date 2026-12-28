//! What a task row shows and offers, as data: which chips it draws and in
//! what order, which marks its one accessibility element reads, and which
//! actions it offers in place of its context menu (#1352). Each client words
//! them; the order and the choices are here, so a row reads the same in
//! every client.
//!
//! Ported from the Apple app's `TaskRowView.swift`, with its tests.

/// A day a task is due, aimed for or scheduled on, already worded by the shared
/// vocabulary ("tomorrow", "overdue").
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RowDay {
    /// The words.
    pub text: String,
    /// Whether the day has passed.
    pub is_past: bool,
}

/// What a row knows about its task, each fact already worded where it is
/// text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RowFacts {
    /// Done or cancelled.
    pub is_done: bool,
    /// 1 is highest.
    pub priority: Option<u8>,
    /// Waiting on a task that is still open (`Query::Blocked`).
    pub is_blocked: bool,
    /// A `hard` place requirement known not to be met where the user is.
    pub not_actionable_here: bool,
    /// The stream's name, when it has loaded.
    pub stream: Option<String>,
    /// The contexts' names.
    pub contexts: Vec<String>,
    /// The day it is aimed for: its target, which is not a deadline.
    pub target: Option<RowDay>,
    /// When it is due: its hard deadline.
    pub due: Option<RowDay>,
    /// When it is scheduled.
    pub scheduled: Option<RowDay>,
    /// `30m`, `1h30m`.
    pub estimate: Option<String>,
    /// `low`, `med`, `high`.
    pub energy: Option<String>,
    /// `2 constraints (1 hard)`.
    pub constraints: Option<String>,
    /// How many times it has been pushed out.
    pub deferrals: i64,
    /// How many files it has, removed ones not counted.
    pub attachments: u32,
}

/// One chip under a row's title.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RowChip {
    /// "Not actionable here", drawn like a late date.
    NotActionableHere,
    /// The stream, by name.
    Stream {
        /// Its name.
        name: String,
    },
    /// A context, by name.
    Context {
        /// Its name.
        name: String,
    },
    /// The day it is aimed for, worded apart from a deadline.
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
    /// When it is scheduled; only when it has neither a target nor a due day.
    Scheduled {
        /// The day's words.
        text: String,
        /// Drawn late.
        late: bool,
    },
    /// The estimate's words.
    Estimate {
        /// `30m`.
        text: String,
    },
    /// The energy's words.
    Energy {
        /// `low`.
        text: String,
    },
    /// The constraints' summary.
    Constraints {
        /// `2 constraints (1 hard)`.
        text: String,
    },
    /// Pushed out this many times; from the second deferral.
    Deferred {
        /// How many.
        count: u32,
    },
}

impl RowChip {
    /// Whether the chip is drawn late.
    #[must_use]
    pub const fn is_late(&self) -> bool {
        match self {
            Self::NotActionableHere => true,
            Self::Target { late, .. } | Self::Due { late, .. } | Self::Scheduled { late, .. } => {
                *late
            }
            _ => false,
        }
    }
}

/// The chips a row draws, in order. "Not actionable here" is first: it is the
/// one fact on the row about where the user is now, and it blocks nothing. A
/// target and a deadline are two chips, the deadline first, since missing one
/// is not missing the other. A scheduled day shows only when there is neither,
/// and a deferral count only from the second, where it stops being noise and
/// starts being a pattern.
#[must_use]
pub fn row_chips(facts: &RowFacts) -> Vec<RowChip> {
    let mut chips = Vec::new();
    if facts.not_actionable_here {
        chips.push(RowChip::NotActionableHere);
    }
    if let Some(name) = &facts.stream {
        chips.push(RowChip::Stream { name: name.clone() });
    }
    chips.extend(
        facts
            .contexts
            .iter()
            .map(|name| RowChip::Context { name: name.clone() }),
    );
    if let Some(due) = &facts.due {
        chips.push(RowChip::Due {
            text: due.text.clone(),
            late: due.is_past,
        });
    }
    if let Some(target) = &facts.target {
        chips.push(RowChip::Target {
            text: target.text.clone(),
            late: target.is_past,
        });
    }
    if let (None, None, Some(day)) = (&facts.due, &facts.target, &facts.scheduled) {
        chips.push(RowChip::Scheduled {
            text: day.text.clone(),
            late: day.is_past,
        });
    }
    if let Some(text) = &facts.estimate {
        chips.push(RowChip::Estimate { text: text.clone() });
    }
    if let Some(text) = &facts.energy {
        chips.push(RowChip::Energy { text: text.clone() });
    }
    if let Some(text) = &facts.constraints {
        chips.push(RowChip::Constraints { text: text.clone() });
    }
    if facts.deferrals > 1 {
        chips.push(RowChip::Deferred {
            count: u32::try_from(facts.deferrals).unwrap_or(u32::MAX),
        });
    }
    chips
}

/// One part of what a row's single accessibility element reads after its
/// title.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RowSpoken {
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
        chip: RowChip,
    },
}

/// What the row's one element reads after its title: the state the row
/// draws as marks — the multi-selection tick, the check, the priority badge,
/// the waiting icon, the paperclip — then every chip, in the order they are drawn, so the
/// two cannot drift. Empty for an open task with nothing on it.
#[must_use]
pub fn row_spoken(facts: &RowFacts, is_ticked: bool) -> Vec<RowSpoken> {
    let mut parts = Vec::new();
    if is_ticked {
        parts.push(RowSpoken::Selected);
    }
    if facts.is_done {
        parts.push(RowSpoken::Completed);
    }
    if let Some(priority) = facts.priority {
        parts.push(RowSpoken::Priority { priority });
    }
    if facts.is_blocked {
        parts.push(RowSpoken::Waiting);
    }
    if facts.attachments > 0 {
        parts.push(RowSpoken::Attachments {
            count: facts.attachments,
        });
    }
    parts.extend(
        row_chips(facts)
            .into_iter()
            .map(|chip| RowSpoken::Chip { chip }),
    );
    parts
}

/// An accessibility action on a task row: a context-menu entry, for a
/// `VoiceOver`, Voice Control or Switch Control user who cannot open the
/// menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RowAction {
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
    /// Take it out of the Inbox, leaving it with no stream and no date.
    KeepWithoutStream,
}

/// What a row offers, in the menu's order. A done or cancelled task is
/// reopened where an open one is completed, as the menu swaps the two. An open
/// one in the Inbox can also leave it with no stream (ADR-0046 §3). Every
/// one writes the task, so a vault whose edit gate locks tasks offers none:
/// the menu disables them, and an action list has no disabled entry to show
/// instead.
#[must_use]
pub fn row_actions(is_done: bool, in_inbox: bool, editable: bool) -> Vec<RowAction> {
    if !editable {
        return Vec::new();
    }
    let first = if is_done {
        RowAction::Reopen
    } else {
        RowAction::Complete
    };
    let mut actions = vec![
        first,
        RowAction::DeferTomorrow,
        RowAction::Schedule,
        RowAction::Move,
    ];
    if in_inbox && !is_done {
        actions.push(RowAction::KeepWithoutStream);
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_open_task_offers_complete_defer_schedule_and_move() {
        assert_eq!(
            row_actions(false, false, true),
            [
                RowAction::Complete,
                RowAction::DeferTomorrow,
                RowAction::Schedule,
                RowAction::Move
            ]
        );
    }

    #[test]
    fn a_done_task_offers_reopen_in_place_of_complete() {
        let offered = row_actions(true, true, true);
        assert_eq!(offered[0], RowAction::Reopen);
        assert!(!offered.contains(&RowAction::Complete));
        assert_eq!(offered.len(), 4);
    }

    /// An Inbox row can be kept with no stream; a list it is not in offers
    /// nothing it is already out of.
    #[test]
    fn an_inbox_task_can_be_kept_without_a_stream() {
        let offered = row_actions(false, true, true);
        assert_eq!(offered.last(), Some(&RowAction::KeepWithoutStream));
        assert!(!row_actions(false, false, true).contains(&RowAction::KeepWithoutStream));
    }

    /// A target and a deadline are never one chip, and either stands in for
    /// the plan.
    #[test]
    fn a_target_is_not_drawn_as_a_deadline() {
        let both = RowFacts {
            target: Some(day("yesterday", true)),
            due: Some(day("tomorrow", false)),
            scheduled: Some(day("today", false)),
            ..RowFacts::default()
        };
        let (target, due) = (
            RowChip::Target {
                text: "yesterday".into(),
                late: true,
            },
            RowChip::Due {
                text: "tomorrow".into(),
                late: false,
            },
        );
        assert_eq!(row_chips(&both), [due, target.clone()]);
        assert!(target.is_late());
        let aimed = RowFacts { due: None, ..both };
        assert_eq!(row_chips(&aimed), [target]);
    }

    #[test]
    fn a_locked_vault_offers_no_action() {
        assert!(row_actions(false, true, false).is_empty());
        assert!(row_actions(true, false, false).is_empty());
    }

    #[test]
    fn a_bare_open_task_reads_nothing() {
        assert!(row_spoken(&RowFacts::default(), false).is_empty());
        assert!(row_chips(&RowFacts::default()).is_empty());
    }

    fn day(text: &str, is_past: bool) -> RowDay {
        RowDay {
            text: text.into(),
            is_past,
        }
    }

    /// Every chip, in the order the row draws them.
    #[test]
    fn the_chips_come_in_the_drawn_order() {
        let facts = RowFacts {
            not_actionable_here: true,
            stream: Some("travel".into()),
            contexts: vec!["errands".into(), "home".into()],
            due: Some(day("overdue", true)),
            scheduled: Some(day("today", false)),
            estimate: Some("30m".into()),
            energy: Some("low".into()),
            constraints: Some("1 constraint".into()),
            deferrals: 3,
            ..RowFacts::default()
        };
        let chips = row_chips(&facts);
        assert_eq!(
            chips,
            [
                RowChip::NotActionableHere,
                RowChip::Stream {
                    name: "travel".into()
                },
                RowChip::Context {
                    name: "errands".into()
                },
                RowChip::Context {
                    name: "home".into()
                },
                RowChip::Due {
                    text: "overdue".into(),
                    late: true
                },
                RowChip::Estimate { text: "30m".into() },
                RowChip::Energy { text: "low".into() },
                RowChip::Constraints {
                    text: "1 constraint".into()
                },
                RowChip::Deferred { count: 3 },
            ],
            "a due day hides the scheduled one"
        );
        let late: Vec<bool> = chips.iter().map(RowChip::is_late).collect();
        assert_eq!(
            late,
            [true, false, false, false, true, false, false, false, false]
        );
    }

    #[test]
    fn a_scheduled_day_shows_without_a_due_one_and_one_deferral_is_noise() {
        let facts = RowFacts {
            scheduled: Some(day("yesterday", true)),
            deferrals: 1,
            ..RowFacts::default()
        };
        assert_eq!(
            row_chips(&facts),
            [RowChip::Scheduled {
                text: "yesterday".into(),
                late: true
            }]
        );
    }

    /// The marks the row draws come first, then the chips in the order they
    /// are drawn.
    #[test]
    fn the_value_reads_state_then_chips() {
        let facts = RowFacts {
            is_done: true,
            priority: Some(1),
            is_blocked: true,
            stream: Some("travel".into()),
            estimate: Some("30m".into()),
            attachments: 2,
            ..RowFacts::default()
        };
        assert_eq!(
            row_spoken(&facts, true),
            [
                RowSpoken::Selected,
                RowSpoken::Completed,
                RowSpoken::Priority { priority: 1 },
                RowSpoken::Waiting,
                RowSpoken::Attachments { count: 2 },
                RowSpoken::Chip {
                    chip: RowChip::Stream {
                        name: "travel".into()
                    }
                },
                RowSpoken::Chip {
                    chip: RowChip::Estimate { text: "30m".into() }
                },
            ]
        );
    }
}
