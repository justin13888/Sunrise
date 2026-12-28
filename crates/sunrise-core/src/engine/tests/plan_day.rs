//! "Plan My Day", a spread over the coming days and the next free slot, over
//! a vault (`docs/08-features/planner.md` §Plan My Day, §Placing tasks).

use super::*;
use crate::engine::PlanError;
use crate::queries::DayToPlan;
use sunrise_domain::planner::{PlanDiff, PlanIntent, PlanPosition, UnplacedReason};
use sunrise_domain::{DeferTarget, TodayGroup, TriageAction};

/// The day of the tests' clock, which these read at 08:00 in UTC.
const TODAY: jiff::civil::Date = jiff::civil::date(2023, 11, 14);

fn day(n: i64) -> SunriseTime {
    SunriseTime::all_day(TODAY.checked_add(jiff::Span::new().days(n)).unwrap())
}

fn at(n: i64, h: i8, m: i8) -> SunriseTime {
    let date = TODAY.checked_add(jiff::Span::new().days(n)).unwrap();
    SunriseTime::floating(date.at(h, m, 0, 0))
}

fn morning() -> (Engine, Arc<FakeClock>, u64) {
    let clock = Arc::new(FakeClock(PLMutex::new(NOW as u64)));
    let now = TODAY.at(8, 0, 0, 0).to_zoned(jiff::tz::TimeZone::UTC);
    let now_ms = u64::try_from(now.unwrap().timestamp().as_millisecond()).unwrap();
    set_clock(&clock, now_ms);
    (engine_clocked(clock.clone()), clock, now_ms)
}

fn planned(e: &Engine, db: &mut Db, title: &str, at: Option<SunriseTime>) -> EntityRef {
    let draft = TaskDraft {
        planned_at: at,
        estimated_duration_s: Some(3600),
        ..Default::default()
    };
    task_with(e, db, title, draft)
}

fn due(e: &Engine, db: &mut Db, title: &str, at: SunriseTime) -> EntityRef {
    let draft = TaskDraft {
        hard_due_at: Some(at),
        estimated_duration_s: Some(3600),
        ..Default::default()
    };
    task_with(e, db, title, draft)
}

fn to_plan(e: &Engine, db: &Db, now_ms: u64) -> DayToPlan {
    match e.query(db, Query::DayToPlan { now_ms }).unwrap() {
        QueryResult::DayToPlan(d) => *d,
        other => panic!("{other:?}"),
    }
}

fn book(e: &Engine, db: &mut Db, n: i64, from: i8, to: i8, task: Option<EntityRef>) {
    let mut draft = block_draft(9, 1, Some("held"));
    draft.starts_at = at(n, from, 0);
    draft.ends_at = at(n, to, 0);
    draft.tasks = task.into_iter().collect();
    e.apply(db, Command::CreateBlock(draft)).unwrap();
}

fn starts(diff: &PlanDiff) -> Vec<(EntityRef, SunriseTime)> {
    let utc = jiff::tz::TimeZone::UTC;
    let mut out: Vec<_> = diff
        .moves
        .iter()
        .map(|m| match &m.after {
            PlanPosition::Slot { start, .. } => (m.item, start.clone()),
            other => panic!("{other:?}"),
        })
        .collect();
    out.sort_by_key(|(_, s)| s.resolve_in(&utc));
    out
}

fn defer(e: &Engine, db: &mut Db, ids: &[EntityRef]) -> Result<(), EngineError> {
    let action = TriageAction::Defer {
        to: DeferTarget::NextFreeSlot,
    };
    let ids = ids.to_vec();
    e.apply(db, Command::Triage { ids, action }).map(|_| ())
}

#[test]
fn the_day_takes_todays_tasks_and_only_shows_the_undated_ones() {
    let (e, _, now_ms) = morning();
    let mut db = db();
    let late = planned(&e, &mut db, "carried", Some(at(-1, 9, 0)));
    let today = planned(&e, &mut db, "today", Some(day(0)));
    let deadline = due(&e, &mut db, "due", day(0));
    planned(&e, &mut db, "timed", Some(at(0, 15, 0)));
    planned(&e, &mut db, "tomorrow", Some(day(1)));
    let loose = planned(&e, &mut db, "loose", None);
    let blocked_out = planned(&e, &mut db, "in a block", Some(day(0)));
    book(&e, &mut db, 0, 10, 11, Some(blocked_out));
    let old_block = planned(&e, &mut db, "block is over", Some(day(0)));
    book(&e, &mut db, -1, 10, 11, Some(old_block));

    let got = to_plan(&e, &db, now_ms);
    assert_eq!(got.date, TODAY);
    let mut rows: Vec<_> = got.tasks.iter().map(|t| (t.task.id, t.why)).collect();
    // Two planned for the same day land together, so by id.
    rows[..2].sort_unstable();
    let mut want = vec![
        (today, Some(TodayGroup::Planned)),
        (old_block, Some(TodayGroup::Planned)),
    ];
    want.sort_unstable();
    want.push((late, Some(TodayGroup::CarriedOver)));
    want.push((deadline, Some(TodayGroup::DueToday)));
    assert_eq!(rows, want);
    let undated: Vec<_> = got.undated.iter().map(|t| (t.task.id, t.why)).collect();
    assert_eq!(undated, [(loose, None)]);
}

/// The place is there to show, and moves nothing (ADR-0051 §4).
#[test]
fn a_tasks_place_is_named_and_never_places_it() {
    let (e, _, now_ms) = morning();
    let mut db = db();
    let place = Command::CreatePlace(sunrise_domain::PlaceDraft {
        name: "Office".into(),
        lat_e7: 0,
        lon_e7: 0,
        radius_m: 150,
        address_label: None,
    });
    let office = e.apply(&mut db, place).unwrap().entity;
    let id = task_with(
        &e,
        &mut db,
        "print",
        TaskDraft {
            planned_at: Some(day(0)),
            scheduling_constraints: vec![ScheduleConstraint {
                time_of_day: None,
                days_of_week: sunrise_domain::WeekdaySet::default(),
                date_range: None,
                at_place: vec![office],
                severity: sunrise_domain::ConstraintSeverity::Hard,
                unknown: sunrise_domain::Unknowns::default(),
            }],
            ..Default::default()
        },
    );
    let other = planned(&e, &mut db, "write", Some(day(0)));
    let got = to_plan(&e, &db, now_ms);
    let row = got.tasks.iter().find(|t| t.task.id == id).unwrap();
    assert_eq!(row.places, ["Office"]);
    let intent = PlanIntent::AutoPlace {
        tasks: vec![id, other],
        day: got.date,
        not_before: None,
        pinned: Vec::new(),
    };
    let diff = e.plan_preview(&db, &intent, now_ms).unwrap();
    assert_eq!(starts(&diff)[0].0, id);
    assert!(diff.violations.is_empty(), "{:#?}", diff.violations);
}

/// The whole day's plan is one commit, and one undo puts every task back.
#[test]
fn a_planned_day_is_undone_in_one_step() {
    let (e, _, now_ms) = morning();
    let mut db = db();
    let carried = planned(&e, &mut db, "carried", Some(at(-40, 9, 0)));
    let deadline = due(&e, &mut db, "due", at(0, 10, 30));
    let blocked = planned(&e, &mut db, "after", Some(day(0)));
    e.apply(
        &mut db,
        Command::SetBlocker {
            id: blocked,
            blocker: carried,
            waits: true,
        },
    )
    .unwrap();
    book(&e, &mut db, 0, 8, 9, None);
    let day_plan = to_plan(&e, &db, now_ms);
    let intent = PlanIntent::AutoPlace {
        tasks: day_plan.tasks.iter().map(|t| t.task.id).collect(),
        day: day_plan.date,
        not_before: None,
        pinned: Vec::new(),
    };
    let diff = e.plan_preview(&db, &intent, now_ms).unwrap();
    // The deadline first, then the blocker, then what waits on it.
    let order: Vec<_> = starts(&diff).into_iter().map(|(id, _)| id).collect();
    assert_eq!(order, [deadline, carried, blocked]);
    let (moved, commit) = e.plan_apply(&mut db, &diff, now_ms).unwrap();
    assert_eq!(moved, 3);
    assert_eq!(task_of(&e, &db, carried).deferred_count, 0);
    let undone = e.plan_undo(&mut db, commit).unwrap();
    assert_eq!((undone.restored, undone.skipped.len()), (3, 0));
    assert_eq!(task_of(&e, &db, carried).planned_at, Some(at(-40, 9, 0)));
    assert_eq!(task_of(&e, &db, deadline).planned_at, None);
    assert_eq!(task_of(&e, &db, blocked).planned_at, Some(day(0)));
}

/// A spread is a deferral of each task it moves, and an undo takes it back.
#[test]
fn a_spread_counts_a_deferral_and_leaves_what_did_not_fit() {
    let (e, _, now_ms) = morning();
    let mut db = db();
    let moved = planned(&e, &mut db, "moved", Some(at(0, 9, 0)));
    let stays = due(&e, &mut db, "stays", at(0, 8, 30));
    let intent = PlanIntent::Spread {
        tasks: vec![stays, moved],
        from: TODAY,
    };
    let diff = e.plan_preview(&db, &intent, now_ms).unwrap();
    assert_eq!(diff.unplaced.len(), 1, "{diff:#?}");
    assert_eq!(diff.unplaced[0].item, stays);
    assert_eq!(diff.unplaced[0].reason, UnplacedReason::PastDeadline);
    let (_, commit) = e.plan_apply(&mut db, &diff, now_ms).unwrap();
    let task = task_of(&e, &db, moved);
    assert_eq!(
        (task.planned_at, task.deferred_count),
        (Some(at(0, 10, 0)), 1)
    );
    assert_eq!(task_of(&e, &db, stays).deferred_count, 0);
    e.plan_undo(&mut db, commit).unwrap();
    let task = task_of(&e, &db, moved);
    assert_eq!(
        (task.planned_at, task.deferred_count),
        (Some(at(0, 9, 0)), 0)
    );
}

/// The next free slot is a gap today where there is one, around what is
/// planned and after what the task waits on.
#[test]
fn the_next_free_slot_is_a_real_gap() {
    let (e, _, _) = morning();
    let mut db = db();
    book(&e, &mut db, 0, 8, 11, None);
    planned(&e, &mut db, "lunch", Some(at(0, 11, 30)));
    let a = planned(&e, &mut db, "a", Some(day(-3)));
    let utc = jiff::tz::TimeZone::UTC;
    defer(&e, &mut db, &[a]).unwrap();
    let got = task_of(&e, &db, a);
    let slot = got.planned_at.unwrap().resolve_in(&utc);
    assert_eq!(slot, at(0, 12, 30).resolve_in(&utc));
    assert_eq!(got.deferred_count, 1);

    // One waiting on work in a block goes after the block, though the work
    // has no time of its own.
    let work = planned(&e, &mut db, "work", None);
    book(&e, &mut db, 1, 9, 10, Some(work));
    let b = planned(&e, &mut db, "b", Some(day(0)));
    let wait = Command::SetBlocker {
        id: b,
        blocker: work,
        waits: true,
    };
    e.apply(&mut db, wait).unwrap();
    defer(&e, &mut db, &[b]).unwrap();
    let slot = task_of(&e, &db, b).planned_at.unwrap().resolve_in(&utc);
    assert_eq!(slot, at(1, 10, 0).resolve_in(&utc));
}

/// A task already planned for a later week defers from there.
#[test]
fn the_next_free_slot_of_a_later_plan_is_after_it() {
    let (e, _, _) = morning();
    let mut db = db();
    let later = planned(&e, &mut db, "later", Some(at(20, 9, 0)));
    defer(&e, &mut db, &[later]).unwrap();
    assert_eq!(task_of(&e, &db, later).planned_at, Some(at(20, 10, 0)));
}

/// One task with no slot refuses the whole deferral, and the refusal names
/// every one and what is in its way.
#[test]
fn a_deferral_with_no_slot_for_one_writes_nothing_and_says_why() {
    let (e, _, _) = morning();
    let mut db = db();
    let fits = planned(&e, &mut db, "fits", Some(day(0)));
    let tight = due(&e, &mut db, "Report", at(0, 8, 30));
    let waits = planned(&e, &mut db, "Send it", Some(day(0)));
    let wait = Command::SetBlocker {
        id: waits,
        blocker: planned(&e, &mut db, "Sign it", None),
        waits: true,
    };
    e.apply(&mut db, wait).unwrap();
    let Err(EngineError::Invalid(why)) = defer(&e, &mut db, &[fits, tight, waits]) else {
        panic!("accepted");
    };
    for part in [
        "\u{201c}Report\u{201d} has no free time before its deadline",
        "\u{201c}Send it\u{201d} waits on \u{201c}Sign it\u{201d}, which has no time ahead",
    ] {
        assert!(why.contains(part), "{why}");
    }
    assert_eq!(task_of(&e, &db, fits).planned_at, Some(day(0)));
}

/// The refusal of one already planned for after the days being filled says
/// that, and not that they are full.
#[test]
fn a_deferral_of_one_planned_for_later_says_so() {
    let (e, _, _) = morning();
    let mut db = db();
    let near = planned(&e, &mut db, "near", Some(day(0)));
    let later = planned(&e, &mut db, "Renew it", Some(day(20)));
    let Err(EngineError::Invalid(why)) = defer(&e, &mut db, &[near, later]) else {
        panic!("accepted");
    };
    assert_eq!(why, "\u{201c}Renew it\u{201d} is already planned for later");
    assert_eq!(task_of(&e, &db, near).deferred_count, 0);
}

/// Each reason is told as itself. A task the search never reached was not
/// found to have no free time.
#[test]
fn a_refusal_says_what_was_found() {
    let db = db();
    let id = EntityRef::new(EntityKind::Task, [7; 16]);
    let told = |reason| {
        let slots = std::collections::BTreeMap::from([(id, Err(reason))]);
        let all = crate::engine::triage::no_slot(db.conn(), &slots)
            .unwrap()
            .unwrap();
        all.replace(&format!("\u{201c}{id}\u{201d} "), "")
    };
    let days = sunrise_domain::planner::SPREAD_DAYS;
    assert_eq!(
        told(UnplacedReason::NoRoom),
        format!("has no free time in the next {days} days")
    );
    assert_eq!(
        told(UnplacedReason::PlannedLater),
        "is already planned for later"
    );
    assert_eq!(
        told(UnplacedReason::NotSearched),
        "was not reached by the search for free time: defer fewer tasks at once"
    );
}

/// The middle day of a block over three has no free time, so nothing is
/// placed under it.
#[test]
fn a_block_over_several_days_takes_the_whole_of_the_middle_one() {
    let (e, _, now_ms) = morning();
    let mut db = db();
    let mut away = block_draft(9, 1, Some("Away"));
    away.starts_at = at(-1, 9, 0);
    away.ends_at = at(1, 12, 0);
    e.apply(&mut db, Command::CreateBlock(away)).unwrap();
    let a = planned(&e, &mut db, "a", Some(day(0)));
    let intent = PlanIntent::AutoPlace {
        tasks: vec![a],
        day: TODAY,
        not_before: None,
        pinned: Vec::new(),
    };
    let diff = e.plan_preview(&db, &intent, now_ms).unwrap();
    assert!(diff.moves.is_empty(), "{diff:#?}");
    assert_eq!(diff.unplaced[0].reason, UnplacedReason::NoRoom);
    defer(&e, &mut db, &[a]).unwrap();
    let utc = jiff::tz::TimeZone::UTC;
    let slot = task_of(&e, &db, a).planned_at.unwrap().resolve_in(&utc);
    assert_eq!(slot, at(1, 12, 0).resolve_in(&utc));
}

/// A task completed or deleted since the preview is not placed: the plan is
/// stale, and nothing is written or counted.
#[test]
fn a_task_completed_or_deleted_since_makes_the_plan_stale() {
    for gone in [|id| Command::CompleteTask(id), |id| Command::DeleteTask(id)] {
        let (e, _, now_ms) = morning();
        let mut db = db();
        let a = planned(&e, &mut db, "a", Some(at(0, 9, 0)));
        let b = planned(&e, &mut db, "b", Some(at(0, 9, 0)));
        let intent = PlanIntent::Spread {
            tasks: vec![a, b],
            from: TODAY,
        };
        let diff = e.plan_preview(&db, &intent, now_ms).unwrap();
        assert_eq!(diff.moves.len(), 2);
        e.apply(&mut db, gone(a)).unwrap();
        let ops = op_count(&db);
        let applied = e.plan_apply(&mut db, &diff, now_ms);
        assert!(matches!(applied, Err(PlanError::Stale)), "{applied:?}");
        assert_eq!(op_count(&db), ops);
        assert_eq!(task_of(&e, &db, b).deferred_count, 0);
    }
}

/// A day the schedule gives fewer waking hours takes less.
#[test]
fn the_waking_hours_bound_a_planned_day() {
    let (e, _, now_ms) = morning();
    let mut db = db();
    let nine_to_eleven = Command::SetPreference {
        key: "day_schedule.weekday.TU".into(),
        value: sunrise_domain::PrefValue::DayWindow {
            wake: jiff::civil::time(9, 0, 0, 0),
            sleep: jiff::civil::time(11, 0, 0, 0),
        },
        target: sunrise_domain::PrefTarget::Vault,
    };
    e.apply(&mut db, nine_to_eleven).unwrap();
    let ids: Vec<_> = (0..3)
        .map(|n| planned(&e, &mut db, &format!("t{n}"), Some(day(0))))
        .collect();
    let intent = PlanIntent::AutoPlace {
        tasks: ids,
        day: TODAY,
        not_before: None,
        pinned: Vec::new(),
    };
    let diff = e.plan_preview(&db, &intent, now_ms).unwrap();
    let utc = jiff::tz::TimeZone::UTC;
    let at_nine: Vec<_> = starts(&diff)
        .iter()
        .map(|(_, s)| s.resolve_in(&utc))
        .collect();
    let want = [at(0, 9, 0), at(0, 10, 0)].map(|t| t.resolve_in(&utc));
    assert_eq!(at_nine, want);
    assert_eq!(diff.unplaced[0].reason, UnplacedReason::NoRoom);
}
