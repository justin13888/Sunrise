//! The annotate grammar, token by token.

use super::*;
use sunrise_id::EntityKind;

/// A fixed instant: 2026-01-01 00:00:00 UTC.
fn now() -> Timestamp {
    "2026-01-01T00:00:00Z".parse().expect("valid timestamp")
}

fn sid(n: u8) -> EntityRef {
    EntityRef::new(EntityKind::Stream, [n; 16])
}
fn cid(n: u8) -> EntityRef {
    EntityRef::new(EntityKind::Context, [n; 16])
}

fn streams() -> Vec<NamedRef<'static>> {
    vec![
        NamedRef {
            id: sid(1),
            name: "Inbox",
        },
        NamedRef {
            id: sid(2),
            name: "Travel",
        },
    ]
}

fn contexts() -> Vec<NamedRef<'static>> {
    vec![
        NamedRef {
            id: cid(1),
            name: "home",
        },
        NamedRef {
            id: cid(2),
            name: "deep-work",
        },
    ]
}

fn pid(n: u8) -> EntityRef {
    EntityRef::new(EntityKind::Place, [n; 16])
}

fn places() -> Vec<NamedRef<'static>> {
    vec![
        NamedRef {
            id: pid(1),
            name: "Office",
        },
        NamedRef {
            id: pid(2),
            name: "Shop",
        },
    ]
}

fn edit(input: &str) -> TaskEdit {
    let (streams, contexts, places) = (streams(), contexts(), places());
    let names = Names {
        streams: &streams,
        contexts: &contexts,
        places: &places,
    };
    parse(input, &names, now(), &TimeZone::UTC)
}

fn preview(e: &TaskEdit) -> String {
    let (streams, contexts, places) = (streams(), contexts(), places());
    let names = Names {
        streams: &streams,
        contexts: &contexts,
        places: &places,
    };
    e.preview(&names, &TimeZone::UTC)
}

/// A task that holds nothing.
fn none() -> HeldSets {
    HeldSets::default()
}

/// A task that holds these contexts.
fn with(contexts: &[EntityRef]) -> HeldSets {
    HeldSets {
        contexts: contexts.to_vec(),
        ..HeldSets::default()
    }
}

#[test]
fn every_facet_the_patch_carries_is_reachable() {
    // Three different days, so routing one date word to another's field
    // fails: `now()` is Thursday 2026-01-01.
    let e = edit("!2 %high ~90m ^tomorrow target:saturday due:monday @home #travel");
    assert!(e.errors.is_empty(), "{:?}", e.errors);
    let p = e.patch_for(&none());
    assert_eq!(p.priority, Some(Some(2)));
    assert_eq!(p.energy, Some(Some(Energy::High)));
    assert_eq!(p.estimated_duration_s, Some(Some(90 * 60)));
    let day = |d| Some(Some(SunriseTime::all_day(jiff::civil::date(2026, 1, d))));
    assert_eq!(p.planned_at, day(2));
    assert_eq!(p.target_at, day(3));
    assert_eq!(p.hard_due_at, day(5));
    assert_eq!(p.contexts, Some(vec![cid(1)]));
    assert_eq!(e.stream(), Some(sid(2)));
}

/// A target alone is an edit, and a target that spans words consumes
/// them and only them.
#[test]
fn a_target_alone_is_an_edit_and_may_span_words() {
    assert!(edit("").is_empty());
    let e = edit("target:friday");
    assert!(!e.is_empty());
    assert!(e.errors.is_empty(), "{:?}", e.errors);
    let e = edit("target:next friday @home");
    assert!(e.errors.is_empty(), "{:?}", e.errors);
    let p = e.patch_for(&none());
    assert_eq!(
        p.target_at,
        edit("target:next friday").patch_for(&none()).target_at
    );
    assert_ne!(
        p.target_at,
        edit("target:next").patch_for(&none()).target_at
    );
    assert_eq!(p.contexts, Some(vec![cid(1)]));
    assert!(preview(&e).contains("target"));
    assert!(matches!(
        edit("target:someday-ish").errors.as_slice(),
        [EditError::BadDate(_)]
    ));
}

#[test]
fn a_dash_clears_rather_than_leaving_alone() {
    // `TaskPatch` distinguishes "leave alone" from "set to nothing"; with
    // no `-` form the second is unreachable, so a priority set by accident
    // could never be removed.
    let e = edit("!- %- ~- ^- target:- due:-");
    assert!(e.errors.is_empty(), "{:?}", e.errors);
    let p = e.patch_for(&none());
    assert_eq!(p.priority, Some(None));
    assert_eq!(p.energy, Some(None));
    assert_eq!(p.estimated_duration_s, Some(None));
    assert_eq!(p.planned_at, Some(None));
    assert_eq!(p.hard_due_at, Some(None));
    assert_eq!(p.target_at, Some(None));
}

#[test]
fn contexts_add_and_remove_against_what_the_task_already_carries() {
    let e = edit("@deep-work @-home");
    assert_eq!(e.patch_for(&with(&[cid(1)])).contexts, Some(vec![cid(2)]));
    // Adding one already present is idempotent, not a duplicate.
    let e = edit("@home");
    assert_eq!(e.patch_for(&with(&[cid(1)])).contexts, Some(vec![cid(1)]));
}

#[test]
fn a_bare_at_dash_clears_every_context() {
    let e = edit("@-");
    assert_eq!(e.patch_for(&with(&[cid(1)])).contexts, Some(vec![]));
}

#[test]
fn a_bare_word_is_refused_rather_than_becoming_a_title() {
    // Capture absorbs unrecognised text into the title because a capture
    // line *is* a title. An annotate line is not.
    let e = edit("tomorow");
    assert!(e.is_empty());
    assert_eq!(e.errors, vec![EditError::NotAToken("tomorow".into())]);
    assert!(e
        .error_note()
        .unwrap()
        .contains("an edit line is not a title"));
}

#[test]
fn unresolvable_tokens_are_reported_one_by_one() {
    let e = edit("#nope @nope !9 %sideways ~banana");
    assert_eq!(e.errors.len(), 5, "{:?}", e.errors);
    assert!(e.is_empty());
}

#[test]
fn a_multi_word_date_does_not_swallow_the_token_after_it() {
    let c = edit("^tomorrow !1");
    assert!(c.errors.is_empty(), "{:?}", c.errors);
    assert_eq!(c.patch_for(&none()).priority, Some(Some(1)));
    assert!(c.patch_for(&none()).planned_at.is_some());
}

#[test]
fn a_date_spanning_words_consumes_them_and_only_them() {
    // Both date sigils take a second word here, so the cursor has to skip
    // it: re-reading "friday" or "monday" as a token would report
    // `NotAToken`, and stepping back would re-read the sigil itself.
    let e = edit("^next friday !1 due:next monday @home");
    assert!(e.errors.is_empty(), "{:?}", e.errors);
    let p = e.patch_for(&none());
    assert_eq!(
        p.planned_at,
        edit("^next friday").patch_for(&none()).planned_at
    );
    assert_eq!(
        p.hard_due_at,
        edit("due:next monday").patch_for(&none()).hard_due_at
    );
    assert_ne!(p.planned_at, edit("^next").patch_for(&none()).planned_at);
    assert_eq!(p.priority, Some(Some(1)));
    assert_eq!(p.contexts, Some(vec![cid(1)]));
}

#[test]
fn durations_read_the_forms_people_type() {
    for (text, secs) in [
        ("~30m", 30 * 60),
        ("~2h", 2 * 3600),
        ("~1h30m", 5400),
        ("~90", 5400),
    ] {
        let e = edit(text);
        assert_eq!(
            e.patch_for(&none()).estimated_duration_s,
            Some(Some(secs)),
            "{text}"
        );
    }
}

/// The estimate a list shows is one `edit` accepts back: the CLI's task
/// detail prints [`crate::phrase::short_duration`], and a user who types
/// that text after `~` must get the same estimate, not a refusal.
#[test]
fn the_displayed_estimate_reads_back_as_the_same_seconds() {
    for secs in [60, 30 * 60, 3600, 3900, 5400, 7200, 25 * 3600 + 59 * 60] {
        let shown = crate::phrase::short_duration(secs);
        let e = edit(&format!("~{shown}"));
        assert!(e.errors.is_empty(), "{shown}: {:?}", e.errors);
        assert_eq!(
            e.patch_for(&none()).estimated_duration_s,
            Some(Some(secs)),
            "{shown}"
        );
        // The edit's own change summary names the estimate in the same
        // form the list shows, so the two never disagree.
        assert!(preview(&e).contains(&format!("~{shown}")), "{shown}");
    }
}

#[test]
fn a_row_the_caller_left_out_is_not_a_resolution_target() {
    // Archived rows are filtered by the caller, exactly as they are for
    // `capture::parse`; anything absent from the candidate list is
    // reported rather than guessed at.
    let ctxs = vec![contexts()[1]];
    let e = parse(
        "@home",
        &Names {
            contexts: &ctxs,
            ..Names::default()
        },
        now(),
        &TimeZone::UTC,
    );
    assert_eq!(e.errors, vec![EditError::UnknownContext("home".into())]);
}

#[test]
fn a_prefix_resolves_exactly_as_it_does_in_capture() {
    assert_eq!(edit("#trav").stream(), Some(sid(2)));
    assert_eq!(
        edit("@deep").patch_for(&none()).contexts,
        Some(vec![cid(2)])
    );
}

#[test]
fn the_preview_says_what_will_change() {
    let line = preview(&edit("!1 %low @home #travel !-"));
    // The last `!-` wins: an annotate line is applied left to right.
    assert!(line.contains("clear priority"), "{line}");
    assert!(line.contains("+@home"), "{line}");
    assert!(line.contains("\u{2192} #Travel"), "{line}");
}

#[test]
fn an_empty_edit_previews_as_nothing_to_change() {
    assert_eq!(preview(&TaskEdit::default()), "nothing to change");
}

// ---- rules, blockers and staleness ----

fn tid(n: u8) -> EntityRef {
    EntityRef::new(EntityKind::Task, [n; 16])
}

fn rules_of(line: &str, held: &[ScheduleConstraint]) -> Vec<ScheduleConstraint> {
    let e = edit(line);
    assert!(e.errors.is_empty(), "{line}: {:?}", e.errors);
    e.constraints_for(held).expect("the line holds rules")
}

fn rule(line: &str) -> ScheduleConstraint {
    let mut list = rules_of(line, &[]);
    assert_eq!(list.len(), 1, "{line}");
    list.remove(0)
}

/// Each kind of rule reads as the constraint it names, hard or soft.
#[test]
fn every_kind_of_rule_is_reachable() {
    use crate::constraint::{DateRange, TimeOfDayRange, WeekdaySet};
    use crate::rrule::Weekday::{Fr, Mo, Sa, Su, Th, Tu, We};
    use jiff::civil::{date, time};

    let morning = TimeOfDayRange::new(time(9, 0, 0, 0), time(12, 0, 0, 0));
    for line in ["only:9am-12pm", "only:09:00-12:00", "only:9-12"] {
        let c = rule(line);
        assert_eq!(c.time_of_day, Some(morning.clone()), "{line}");
        assert_eq!(c.severity, ConstraintSeverity::Hard);
    }
    let night = rule("prefer:10pm-2am");
    assert_eq!(night.severity, ConstraintSeverity::Soft);
    assert!(night.time_of_day.expect("a window").wraps());

    for (line, days) in [
        ("only:weekdays", vec![Mo, Tu, We, Th, Fr]),
        ("only:mon-fri", vec![Mo, Tu, We, Th, Fr]),
        ("only:weekends", vec![Sa, Su]),
        ("only:mon,WED", vec![Mo, We]),
        ("only:sat-mon", vec![Sa, Su, Mo]),
    ] {
        assert_eq!(
            rule(line).days_of_week,
            WeekdaySet::from_days(days),
            "{line}"
        );
    }

    let august = DateRange::new(date(2026, 8, 1), Some(date(2026, 8, 31)));
    assert_eq!(rule("only:2026-08-01..2026-08-31").date_range, Some(august));
    assert_eq!(
        rule("prefer:today..").date_range,
        Some(DateRange::new(date(2026, 1, 1), None))
    );
    assert_eq!(rule("only:at:off").at_place, [pid(1)], "a unique prefix");
}

/// A second place of one severity widens where the task can be done, so it
/// joins the first; a rule already held is not written twice.
#[test]
fn rules_add_to_what_the_task_holds() {
    let held = rules_of("only:at:office only:weekdays", &[]);
    assert_eq!(held.len(), 2);
    let more = rules_of("only:at:shop only:weekdays prefer:at:shop", &held);
    assert_eq!(more.len(), 3);
    assert_eq!(more[0].at_place, [pid(1), pid(2)]);
    assert_eq!(more[1], held[1]);
    assert_eq!(more[2].severity, ConstraintSeverity::Soft);
}

/// `-` takes one rule, or every rule of a severity, and leaves the rest.
#[test]
fn rules_are_removed_one_by_one_or_by_severity() {
    let held = rules_of("only:at:office only:at:shop only:weekdays prefer:9-12", &[]);
    let left = rules_of("only:-weekdays only:-at:office", &held);
    assert_eq!(left.len(), 2);
    assert_eq!(left[0].at_place, [pid(2)]);
    let left = rules_of("only:-at:office only:-at:shop", &held);
    assert_eq!(left.len(), 2, "no empty rule stays: {left:?}");
    let soft = rules_of("only:-", &held);
    assert_eq!(soft, [rule("prefer:9-12")]);
    assert!(rules_of("only:- prefer:-", &held).is_empty());
}

#[test]
fn a_rule_that_cannot_be_read_is_refused() {
    for line in [
        "only:sometimes",
        "only:9-9",
        "only:2026-08-31..2026-08-01",
        "prefer:monday..9am",
    ] {
        assert!(
            matches!(edit(line).errors.as_slice(), [EditError::BadRule(_)]),
            "{line}: {:?}",
            edit(line)
        );
    }
    assert_eq!(
        edit("only:at:nowhere").errors,
        [EditError::UnknownPlace("nowhere".into())]
    );
    assert!(matches!(
        edit("only:").errors.as_slice(),
        [EditError::NotAToken(_)]
    ));
}

#[test]
fn blockers_add_remove_and_clear() {
    let held = HeldSets {
        blocked_by: vec![tid(1), tid(2)],
        ..HeldSets::default()
    };
    let (one, three) = (tid(1).to_str(), tid(3).to_str());
    let e = edit(&format!("blocked:{three} blocked:-{one}"));
    assert_eq!(e.blockers(), [tid(3)]);
    assert_eq!(e.patch_for(&held).blocked_by, Some(vec![tid(2), tid(3)]));
    assert_eq!(edit("blocked:-").patch_for(&held).blocked_by, Some(vec![]));
    assert_eq!(edit("!1").patch_for(&held).blocked_by, None);
    assert_eq!(
        edit("blocked:groceries").errors,
        [EditError::BadBlocker("groceries".into())]
    );
}

#[test]
fn staleness_is_switched_off_and_on() {
    assert_eq!(
        edit("stale:never").patch_for(&none()).never_stale,
        Some(true)
    );
    assert_eq!(edit("stale:-").patch_for(&none()).never_stale, Some(false));
    assert_eq!(
        edit("stale:later").errors,
        [EditError::BadStale("later".into())]
    );
}

/// A routine takes the rules and nothing else, so its caller can refuse a
/// line that says more.
#[test]
fn a_line_of_rules_alone_is_told_apart() {
    assert!(edit("only:weekdays prefer:9-12").is_only_rules());
    assert!(!edit("only:weekdays !1").is_only_rules());
    assert!(!edit("").is_only_rules());
}

#[test]
fn the_preview_words_rules_and_blockers() {
    let id = tid(3).to_str();
    let line = preview(&edit(&format!(
        "only:weekdays prefer:9am-12pm only:-at:office blocked:{id} stale:never"
    )));
    assert_eq!(
        line,
        format!(
            "only weekdays \u{b7} prefer 09:00\u{2013}12:00 \u{b7} not only at Office \u{b7} \
             waits on {id} \u{b7} never stale"
        )
    );
}
