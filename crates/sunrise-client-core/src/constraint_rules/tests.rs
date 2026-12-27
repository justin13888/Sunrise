//! The constraint editor's rules over a list places share.

use super::*;
use crate::places::requirement::PlaceRequirement;
use jiff::civil::date;
use sunrise_domain::SunriseTime;
use sunrise_id::{EntityKind, EntityRef};

fn today() -> Date {
    date(2026, 6, 1)
}

fn place(n: u8) -> EntityRef {
    EntityRef::new(EntityKind::Place, [n; 16])
}

fn at_place(n: u8) -> ScheduleConstraint {
    let mut r = PlaceRequirement::new(Vec::new());
    r.add(place(n));
    r.constraints.remove(0)
}

/// Every kind the menu offers makes a rule the core accepts, listed beside a
/// place that is not one.
#[test]
fn each_kind_starts_as_a_valid_rule() {
    let mut list = vec![at_place(1)];
    for kind in [RuleKind::TimeOfDay, RuleKind::Weekdays, RuleKind::Dates] {
        list = add_rule(list, kind, today());
    }
    assert_eq!(rules(&list), [1, 2, 3], "the place is no rule");
    for c in &list {
        assert_eq!(rule_problem(c), None);
        assert_eq!(c.severity, ConstraintSeverity::Hard);
    }
    assert_eq!(list[3].date_range, Some(DateRange::new(today(), None)));
}

#[test]
fn a_full_list_takes_no_more() {
    let mut list = Vec::new();
    for _ in 0..MAX_CONSTRAINTS + 2 {
        list = add_rule(list, RuleKind::Weekdays, today());
    }
    assert_eq!(list.len(), MAX_CONSTRAINTS);
    assert!(!can_add_rule(&list));
}

/// A rule being changed is held as typed, and said to be wrong, and the list
/// is not written until it is right again.
#[test]
fn a_rule_that_is_not_finished_is_held_and_not_written() {
    let mut held = PlaceRequirement::new(add_rule(Vec::new(), RuleKind::Weekdays, today()));
    let mut rule = held.constraints[0].clone();
    for day in rule.days_of_week.clone().iter() {
        rule.days_of_week = toggle_day(&rule.days_of_week, &day);
    }
    assert_eq!(rule_problem(&rule), Some(RuleProblem::Empty));
    held.constraints = set_rule(held.constraints, 0, rule.clone());
    assert!(held.edited().is_none());
    rule.days_of_week = toggle_day(&rule.days_of_week, &Weekday::Sa);
    held.constraints = set_rule(held.constraints, 0, rule.clone());
    assert_eq!(held.edited(), Some([rule].as_slice()));

    let mut window = add_rule(Vec::new(), RuleKind::TimeOfDay, today()).remove(0);
    if let Some(w) = &mut window.time_of_day {
        w.end = w.start;
    }
    assert_eq!(rule_problem(&window), Some(RuleProblem::SameTimes));
    let mut dates = add_rule(Vec::new(), RuleKind::Dates, today()).remove(0);
    if let Some(d) = &mut dates.date_range {
        d.end = d.start.yesterday().ok();
    }
    assert_eq!(rule_problem(&dates), Some(RuleProblem::DatesReversed));
}

/// Removing a rule that also names a place keeps the place.
#[test]
fn removing_a_rule_keeps_the_place_it_names() {
    let mut rule = add_rule(Vec::new(), RuleKind::TimeOfDay, today()).remove(0);
    rule.at_place = vec![place(2)];
    let list = remove_rule(vec![rule], 0);
    assert_eq!(list, [at_place(2)]);
    assert!(rules(&list).is_empty());
    assert!(remove_rule(list, 7).len() == 1, "an index past the end");
}

/// A day this build has no name for survives a change to the others.
#[test]
fn an_unknown_day_survives_a_toggle() {
    let someday = Weekday::from_raw("XX");
    let days = WeekdaySet::from_days([Weekday::Mo, someday.clone()]);
    let next = toggle_day(&toggle_day(&days, &Weekday::Tu), &Weekday::Mo);
    assert!(next.contains(&someday) && next.contains(&Weekday::Tu));
    assert!(!next.contains(&Weekday::Mo));
}

/// A required rule the task's plan breaks is named and held back, and is
/// written once it allows the plan, or is only preferred (#1478). On
/// 2026-06-06, a Saturday.
#[test]
fn a_rule_the_plan_breaks_is_held_until_it_allows_it() {
    let saturday = SunriseTime::all_day(date(2026, 6, 6));
    let mut held = PlaceRequirement::new(Vec::new());
    held.plan = PlannedFor::new(Some(&saturday), false, &jiff::tz::TimeZone::UTC);
    held.constraints = add_rule(held.constraints, RuleKind::Weekdays, today());
    assert_eq!(outside_plan(&held.constraints, held.plan.as_ref()), [0]);
    assert!(held.edited().is_none());

    let mut preferred = held.clone();
    preferred.constraints[0].severity = ConstraintSeverity::Soft;
    assert!(preferred.edited().is_some());

    let days = &mut held.constraints[0].days_of_week;
    *days = toggle_day(days, &Weekday::Sa);
    assert!(outside_plan(&held.constraints, held.plan.as_ref()).is_empty());
    assert!(held.edited().is_some());
}
