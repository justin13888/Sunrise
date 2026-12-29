//! The planner during a context shift (issue #1627, ADR-0073 §4): a routine
//! occurrence takes the time Today shows it at, and none while it is hidden.

use super::*;
use std::collections::BTreeSet;
use sunrise_domain::planner::{PlanIntent, PlanPosition};
use sunrise_domain::{
    DeferTarget, RoutinePatch, RoutineScope, ShiftDraft, ShiftPolicy, TriageAction,
};

/// The day of the tests' clock, which these read at 08:00 in UTC.
const TODAY: jiff::civil::Date = jiff::civil::date(2023, 11, 14);

fn at(h: i8, m: i8) -> SunriseTime {
    SunriseTime::zoned(TODAY.at(h, m, 0, 0), "UTC")
}

fn ms(h: i8) -> i64 {
    let at = TODAY.at(h, 0, 0, 0).to_zoned(jiff::tz::TimeZone::UTC);
    at.unwrap().timestamp().as_millisecond()
}

/// A vault at 08:00 with a daily routine at `hour`, generated, and a task to
/// place.
fn vault(hour: i8, policy: ShiftPolicy) -> (Engine, Db, EntityRef) {
    let clock = Arc::new(FakeClock(PLMutex::new(0)));
    set_clock(&clock, ms(8).cast_unsigned());
    let (e, mut db) = (engine_clocked(clock), db());
    let draft = routine_draft(
        stream_ref(5),
        "FREQ=DAILY",
        ms(hour),
        RoutineCatchupPolicy::Queue,
        Vec::new(),
    );
    let id = e
        .apply(&mut db, Command::CreateRoutine(draft))
        .unwrap()
        .entity;
    let patch = RoutinePatch {
        shift_policy: Some(policy),
        ..RoutinePatch::default()
    };
    let scope = RoutineScope::All;
    e.apply(&mut db, Command::UpdateRoutine { id, scope, patch })
        .unwrap();
    let now_ms = ms(8).cast_unsigned();
    e.apply(&mut db, Command::MaterializeRoutines { now_ms })
        .unwrap();
    let draft = TaskDraft {
        estimated_duration_s: Some(1800),
        ..Default::default()
    };
    let task = task_with(&e, &mut db, "write", draft);
    (e, db, task)
}

fn go_away(e: &Engine, db: &mut Db, zone: Option<&str>) {
    let draft = ShiftDraft {
        name: "Trip".into(),
        starts_at: Some(ms_to_ts(ms(7) - 2 * DAY_MS)),
        ends_at: None,
        zone: zone.map(str::to_owned),
        place: None,
        primary_streams: BTreeSet::new(),
        primary_contexts: BTreeSet::new(),
    };
    e.apply(db, Command::CreateShift(draft)).unwrap();
}

/// Where "Plan My Day" puts `task`, looking from `hour`.
fn placed(e: &Engine, db: &Db, task: EntityRef, hour: i8) -> SunriseTime {
    let intent = PlanIntent::AutoPlace {
        tasks: vec![task],
        day: TODAY,
        not_before: Some(at(hour, 0)),
        pinned: Vec::new(),
    };
    let diff = e.plan_preview(db, &intent, ms(8).cast_unsigned()).unwrap();
    match &diff.moves[..] {
        [m] => match &m.after {
            PlanPosition::Slot { start, .. } => start.clone(),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_hidden_occurrence_takes_no_time() {
    for policy in [ShiftPolicy::Pause, ShiftPolicy::Skip] {
        let (e, mut db, task) = vault(10, policy.clone());
        assert_eq!(placed(&e, &db, task, 10), at(10, 30), "it is there before");
        go_away(&e, &mut db, None);
        assert_eq!(placed(&e, &db, task, 10), at(10, 0), "{policy:?}");
    }
    let (e, mut db, task) = vault(10, ShiftPolicy::Unchanged);
    go_away(&e, &mut db, None);
    assert_eq!(placed(&e, &db, task, 10), at(10, 30), "nor is it hidden");
}

/// 10:00 in the shift's zone, two hours behind, is 12:00 here.
#[test]
fn a_re_anchored_occurrence_is_busy_where_it_is_shown() {
    let (e, mut db, task) = vault(10, ShiftPolicy::ShiftTz);
    assert_eq!(placed(&e, &db, task, 12), at(12, 0));
    go_away(&e, &mut db, Some("Etc/GMT+2"));
    assert_eq!(placed(&e, &db, task, 10), at(10, 0), "its old time is free");
    assert_eq!(
        placed(&e, &db, task, 12),
        at(12, 30),
        "its shown one is not"
    );
}

/// Tomorrow's 10:00 in a zone fourteen hours ahead is 20:00 today here, and
/// today's was yesterday evening: a day holds what is shown on it.
#[test]
fn a_re_anchored_occurrence_counts_on_the_day_it_is_shown() {
    let (e, mut db, task) = vault(10, ShiftPolicy::ShiftTz);
    assert_eq!(placed(&e, &db, task, 10), at(10, 30));
    assert_eq!(placed(&e, &db, task, 20), at(20, 0));
    go_away(&e, &mut db, Some("Etc/GMT-14"));
    assert_eq!(placed(&e, &db, task, 10), at(10, 0));
    assert_eq!(placed(&e, &db, task, 20), at(20, 30));
}

/// "Next free slot" goes by the same times.
#[test]
fn the_next_free_slot_is_one_a_hidden_occurrence_gives_up() {
    let next = |away: bool| {
        let (e, mut db, task) = vault(8, ShiftPolicy::Pause);
        if away {
            go_away(&e, &mut db, None);
        }
        let action = TriageAction::Defer {
            to: DeferTarget::NextFreeSlot,
        };
        let ids = vec![task];
        e.apply(&mut db, Command::Triage { ids, action }).unwrap();
        task_of(&e, &db, task).planned_at.unwrap()
    };
    assert_ne!(next(false), next(true));
    assert_eq!(next(true), at(8, 0));
}

/// What Today groups under "Paused for NAME" is told apart, in Today's order,
/// but for a task whose hard deadline has come (#1603).
#[test]
fn the_day_tells_apart_what_the_shift_sets_aside() {
    let (e, mut db, _) = vault(22, ShiftPolicy::Unchanged);
    let all_day = |d: i8| Some(SunriseTime::all_day(jiff::civil::date(2023, 11, d)));
    let mut task = |title: &str, stream, planned_at, hard_due_at| {
        let draft = TaskDraft {
            stream_id: Some(stream),
            planned_at,
            hard_due_at,
            ..Default::default()
        };
        task_with(&e, &mut db, title, draft)
    };
    let (trip, work) = (stream_ref(1), stream_ref(2));
    let pack = task("pack", trip, all_day(14), None);
    let tax = task("tax", work, None, all_day(14));
    let old = task("old", work, all_day(13), None);
    let slides = task("slides", work, all_day(14), None);
    let day = |db: &Db| {
        let now_ms = ms(8).cast_unsigned();
        let QueryResult::DayToPlan(day) = e.query(db, Query::DayToPlan { now_ms }).unwrap() else {
            panic!("no day")
        };
        let ids = |rows: &[crate::queries::TaskToPlan]| rows.iter().map(|t| t.task.id).collect();
        let (tasks, paused): (Vec<_>, Vec<_>) = (ids(&day.tasks), ids(&day.paused));
        (tasks, paused, day.paused_for)
    };
    let (tasks, paused, name) = day(&db);
    assert_eq!((tasks.len(), paused.len(), name), (4, 0, None));

    let draft = ShiftDraft {
        name: "Tokyo".into(),
        starts_at: Some(ms_to_ts(ms(7))),
        ends_at: None,
        zone: None,
        place: None,
        primary_streams: [trip].into(),
        primary_contexts: BTreeSet::new(),
    };
    e.apply(&mut db, Command::CreateShift(draft)).unwrap();
    assert_eq!(
        day(&db),
        (vec![pack, tax], vec![slides, old], Some("Tokyo".to_owned()))
    );
}
