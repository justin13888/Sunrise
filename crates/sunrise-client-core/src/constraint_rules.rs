//! The constraint editor's rules: when a task or a routine's tasks may be
//! done (`docs/02-domain/scheduling-constraints.md`, #1478).
//!
//! One list holds every constraint, and two editors share it. A place on its
//! own is [`crate::places::requirement`]'s; everything else, a time of day, a
//! set of weekdays, a date range or several of them together, is a rule here.
//! Both the task editor and the routine editor work on the same list, so a
//! routine is constrained exactly as a task is.
//!
//! A rule is edited as the constraint it is, so what this build does not know
//! about it, and any place it also names, goes back as it came. An edit is
//! laid down even when it is not yet a valid rule, with [`rule_problem`]
//! saying what is wrong, so a half-made change stays on screen; the list is
//! only written once every rule in it is valid
//! ([`crate::places::requirement::PlaceRequirement::edited`]).

use jiff::civil::{time, Date};
use sunrise_domain::constraint::{list_violations, ConstraintError};
use sunrise_domain::{
    ConstraintSeverity, DateRange, PlannedFor, ScheduleConstraint, TimeOfDayRange, Unknowns,
    Weekday, WeekdaySet, MAX_CONSTRAINTS,
};

use crate::places::requirement::is_place_only;

/// What a new rule limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuleKind {
    /// Part of the day.
    TimeOfDay,
    /// Days of the week.
    Weekdays,
    /// Dates.
    Dates,
}

/// Why a rule cannot be saved as it stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuleProblem {
    /// It limits nothing: no day of the week is picked.
    Empty,
    /// The window starts and ends at the same time.
    SameTimes,
    /// The last date is before the first.
    DatesReversed,
    /// Anything else the core refuses, such as a place named twice.
    Invalid,
    /// The task is planned where this `hard` rule does not allow it.
    OutsidePlan,
}

/// The indices of the rules in `list`: every constraint that is not a place
/// on its own.
#[must_use]
pub fn rules(list: &[ScheduleConstraint]) -> Vec<usize> {
    list.iter()
        .enumerate()
        .filter(|(_, c)| !is_place_only(c))
        .map(|(i, _)| i)
        .collect()
}

/// Whether the list has room for another rule.
#[must_use]
pub const fn can_add_rule(list: &[ScheduleConstraint]) -> bool {
    list.len() < MAX_CONSTRAINTS
}

/// `list` with a new `hard` rule of `kind` at its end, starting from the
/// commonest answer: mornings, weekdays, or from `today` on. Unchanged when
/// there is no room.
#[must_use]
pub fn add_rule(
    mut list: Vec<ScheduleConstraint>,
    kind: RuleKind,
    today: Date,
) -> Vec<ScheduleConstraint> {
    if !can_add_rule(&list) {
        return list;
    }
    let mut rule = ScheduleConstraint {
        time_of_day: None,
        days_of_week: WeekdaySet::default(),
        date_range: None,
        at_place: Vec::new(),
        severity: ConstraintSeverity::Hard,
        unknown: Unknowns::new(),
    };
    match kind {
        RuleKind::TimeOfDay => {
            rule.time_of_day = Some(TimeOfDayRange::new(time(9, 0, 0, 0), time(12, 0, 0, 0)));
        }
        RuleKind::Weekdays => {
            rule.days_of_week = WeekdaySet::from_days([
                Weekday::Mo,
                Weekday::Tu,
                Weekday::We,
                Weekday::Th,
                Weekday::Fr,
            ]);
        }
        RuleKind::Dates => rule.date_range = Some(DateRange::new(today, None)),
    }
    list.push(rule);
    list
}

/// `list` with the rule at `index` replaced by `rule`. Unchanged when there is
/// none there.
#[must_use]
pub fn set_rule(
    mut list: Vec<ScheduleConstraint>,
    index: usize,
    rule: ScheduleConstraint,
) -> Vec<ScheduleConstraint> {
    if let Some(slot) = list.get_mut(index) {
        *slot = rule;
    }
    list
}

/// `list` without the rule at `index`. A place it also names stays required,
/// as a place on its own: the editor lists places apart from rules, and
/// removing one must not take the other with it.
#[must_use]
pub fn remove_rule(mut list: Vec<ScheduleConstraint>, index: usize) -> Vec<ScheduleConstraint> {
    if index >= list.len() {
        return list;
    }
    let rule = list.remove(index);
    if !rule.at_place.is_empty() {
        list.insert(
            index,
            ScheduleConstraint {
                time_of_day: None,
                days_of_week: WeekdaySet::default(),
                date_range: None,
                at_place: rule.at_place,
                severity: rule.severity,
                unknown: Unknowns::new(),
            },
        );
    }
    list
}

/// `days` with `day` added, or taken out when it is there. A day token a newer
/// build wrote stays.
#[must_use]
pub fn toggle_day(days: &WeekdaySet, day: &Weekday) -> WeekdaySet {
    let mut next = WeekdaySet::from_days(days.iter().filter(|d| d != day));
    if !days.contains(day) {
        next.insert(day.clone());
    }
    next
}

/// What stops `rule` from being saved, or `None` when nothing does.
#[must_use]
pub fn rule_problem(rule: &ScheduleConstraint) -> Option<RuleProblem> {
    rule.validate().err().map(|e| match e {
        ConstraintError::Empty => RuleProblem::Empty,
        ConstraintError::TimeRange => RuleProblem::SameTimes,
        ConstraintError::DateRange => RuleProblem::DatesReversed,
        ConstraintError::TooMany | ConstraintError::AtPlace => RuleProblem::Invalid,
    })
}

/// The indices of the `hard` rules in `list` that `plan` breaks: what the core
/// refuses to write for a task planned there, so the editor says which rule it
/// is and keeps it until the plan or the rule moves. Empty with no plan.
#[must_use]
pub fn outside_plan(list: &[ScheduleConstraint], plan: Option<&PlannedFor>) -> Vec<usize> {
    let Some(plan) = plan else {
        return Vec::new();
    };
    let mut broken = list_violations(list, plan);
    broken.retain(|i| list[*i].severity == ConstraintSeverity::Hard);
    broken
}

#[cfg(test)]
mod tests;
