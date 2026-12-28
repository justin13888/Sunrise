//! A routine with no time of day (#1480): each occurrence is a day, there from
//! the day it is made for until that day is over.

use super::*;
use jiff::civil::{date, time, Date, DateTime};
use sunrise_domain::{CivilOffset, CompletionUnit, OccurrenceKey, RoutineScope, RoutineView};

/// The day `NOW` is on, at 22:13 UTC.
fn today() -> Date {
    date(2023, 11, 14)
}

struct Whole {
    e: Engine,
    db: Db,
    clock: Arc<FakeClock>,
    rid: EntityRef,
}

/// Every day from today, all day, with `edit` made to the draft.
fn whole(edit: impl FnOnce(&mut RoutineDraft)) -> Whole {
    let clock = Arc::new(FakeClock(PLMutex::new(NOW as u64)));
    let e = engine_clocked(clock.clone());
    let mut db = db();
    let mut d = routine_draft(
        stream_ref(5),
        "FREQ=DAILY",
        NOW,
        RoutineCatchupPolicy::Skip,
        Vec::new(),
    );
    d.starts_at = SunriseTime::all_day(today());
    edit(&mut d);
    let rid = e.apply(&mut db, Command::CreateRoutine(d)).unwrap().entity;
    Whole { e, db, clock, rid }
}

impl Whole {
    fn view(&self) -> RoutineView {
        routine_of(&self.e, &self.db, self.rid)
    }
    fn task(&self, key: &str) -> Task {
        let id = self.view().occurrence_task_id(&OccurrenceKey::from(key));
        task_of(&self.e, &self.db, id)
    }
    fn update(&mut self, patch: RoutinePatch) {
        let cmd = Command::UpdateRoutine {
            id: self.rid,
            scope: RoutineScope::All,
            patch,
        };
        self.e.apply(&mut self.db, cmd).unwrap();
    }
    /// When the routine's open tasks are planned, soonest first.
    fn stream(&self) -> Vec<SunriseTime> {
        let mut planned: Vec<SunriseTime> = match self
            .e
            .query(&self.db, Query::StreamTasks(stream_ref(5)))
            .unwrap()
        {
            QueryResult::StreamTasks(t) | QueryResult::Tasks(t) => {
                t.into_iter().filter_map(|t| t.planned_at).collect()
            }
            other => panic!("{other:?}"),
        };
        planned.sort_by(|a, b| a.cmp_in(b, &jiff::tz::TimeZone::UTC));
        planned
    }
}

/// Made late in the evening it still has today, planned for the day itself,
/// and the vault requires the feature an older build would misread it without.
#[test]
fn a_whole_day_routine_starts_today_however_late_it_is() {
    let w = whole(|_| {});
    let view = w.view();
    assert_eq!(view.routine.starts_at, SunriseTime::all_day(today()));
    assert_eq!(view.next.unwrap().key.as_str(), "2023-11-14T23:59");
    assert_eq!(
        w.task("2023-11-14T23:59").planned_at,
        Some(SunriseTime::all_day(today()))
    );
    let required: i64 =
        w.db.conn()
            .query_row(
                "SELECT count(*) FROM vault_required_features WHERE feature = ?1",
                [crate::feature::ROUTINE_ALL_DAY_FEATURE],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(required, 1);
    w.e.assert_rebuild_identity(&w.db);
}

/// Yesterday's is over when yesterday is: only today's is in view.
#[test]
fn a_whole_day_lapses_with_its_day() {
    let mut w = whole(|_| {});
    let now = (NOW + DAY_MS).cast_unsigned();
    set_clock(&w.clock, now);
    w.e.apply(&mut w.db, Command::MaterializeRoutines { now_ms: now })
        .unwrap();
    assert_eq!(
        w.stream().first(),
        Some(&SunriseTime::all_day(date(2023, 11, 15)))
    );
}

/// An end on a day keeps that day, and a deadline may be any time of it.
#[test]
fn a_whole_day_routine_keeps_its_last_day_and_its_deadline() {
    let last = date(2023, 11, 16);
    let w = whole(|d| {
        d.ends_at = Some(SunriseTime::all_day(last));
        d.template.hard_due_offset = Some(CivilOffset::new(0, Some(time(9, 0, 0, 0))));
    });
    let days = w.stream();
    assert_eq!(days.last(), Some(&SunriseTime::all_day(last)));
    assert_eq!(days.len(), 3);
    assert_eq!(
        w.task("2023-11-16T23:59").hard_due_at,
        Some(SunriseTime::floating(last.at(9, 0, 0, 0)))
    );
}

/// A time of day given up, and taken back, moves every occurrence ahead.
#[test]
fn a_routine_goes_between_a_time_and_the_whole_day() {
    let mut w = whole(|_| {});
    let at = |day: Date| SunriseTime::floating(day.at(23, 30, 0, 0));
    w.update(RoutinePatch {
        starts_at: Some(at(today())),
        ..Default::default()
    });
    assert!(w
        .stream()
        .iter()
        .all(|p| matches!(p, SunriseTime::Floating { .. })));
    assert!(w.stream().contains(&at(today())));
    w.update(RoutinePatch {
        starts_at: Some(SunriseTime::all_day(today())),
        ..Default::default()
    });
    assert!(w
        .stream()
        .iter()
        .all(|p| matches!(p, SunriseTime::AllDay { .. })));
    assert!(w.stream().contains(&SunriseTime::all_day(today())));
}

/// One that repeats after it was done is planned on days too.
#[test]
fn a_whole_day_routine_repeats_after_completion() {
    let mut w = whole(|d| d.rrule = RRule::after_completion(3, CompletionUnit::Day));
    let first = w.task("#1");
    assert_eq!(first.planned_at, Some(SunriseTime::all_day(today())));
    w.e.apply(&mut w.db, Command::CompleteTask(first.id))
        .unwrap();
    assert_eq!(
        w.task("#2").planned_at,
        Some(SunriseTime::all_day(date(2023, 11, 17)))
    );
}

/// What `query` lists of the days whole-day tasks are planned on.
fn days(e: &Engine, db: &Db, query: Query) -> Vec<Date> {
    match e.query(db, query).unwrap() {
        QueryResult::Tasks(tasks) => tasks
            .into_iter()
            .filter_map(|t| match t.planned_at {
                Some(SunriseTime::AllDay { date }) => Some(date),
                _ => None,
            })
            .collect(),
        other => panic!("{other:?}"),
    }
}

/// Made at noon of `first` in New York, that day's is in Today and is not missed
/// at `before`, and is missed and out of Today at `after`.
fn is_missed_only_from(first: Date, before: DateTime, after: DateTime, late_nights: bool) {
    const ROOT: [u8; 32] = [0x41; 32];
    const ZONE: &str = "America/New_York";
    let mut db = db_root(ROOT);
    let (e, noon) = engine_at(ROOT, ZONE, first.at(12, 0, 0, 0));
    if late_nights {
        super::day_schedule::sleep_at_one(&e, &mut db);
    }
    let mut d = routine_draft(
        stream_ref(5),
        "FREQ=DAILY",
        noon.cast_signed(),
        RoutineCatchupPolicy::Skip,
        Vec::new(),
    );
    d.starts_at = SunriseTime::all_day(first);
    e.apply(&mut db, Command::CreateRoutine(d)).unwrap();
    for (at, missed) in [(before, false), (after, true)] {
        let (e, now_ms) = engine_at(ROOT, ZONE, at);
        let today = Query::Today {
            now_ms,
            contexts: Vec::new(),
        };
        let lapsed = days(&e, &db, Query::LapsedOccurrences { now_ms });
        assert_eq!(lapsed.contains(&first), missed, "missed at {at}");
        assert_eq!(
            days(&e, &db, today).contains(&first),
            !missed,
            "Today at {at}"
        );
    }
}

/// Someone who sleeps at 01:00 and wakes at 07:00 is in Monday until then.
#[test]
fn a_whole_day_is_missed_when_the_planner_day_ends_and_not_at_midnight() {
    let next = date(2026, 3, 3);
    is_missed_only_from(
        date(2026, 3, 2),
        next.at(6, 59, 0, 0),
        next.at(7, 0, 0, 0),
        true,
    );
}

/// The clocks go back on this day, so it lasts 25 hours.
#[test]
fn a_whole_day_of_25_hours_is_not_missed_in_its_last_one() {
    is_missed_only_from(
        date(2026, 11, 1),
        date(2026, 11, 1).at(23, 59, 0, 0),
        date(2026, 11, 2).at(0, 0, 0, 0),
        false,
    );
}

/// A routine reads its next day as due at the day's end, whichever way it
/// repeats.
#[test]
fn a_whole_day_is_due_at_its_end_however_it_repeats() {
    let next = |w: &Whole| w.view().next.unwrap().at;
    let calendar = next(&whole(|_| {}));
    let after = whole(|d| d.rrule = RRule::after_completion(3, CompletionUnit::Day));
    assert_eq!(next(&after), calendar);
    assert_eq!(calendar.to_string(), "2023-11-14T23:59:00Z");
}

/// A day has no time to be reminded at, so its reminder comes in the morning,
/// when the one of a deadline on that day does; a single task's does too.
#[test]
fn a_whole_day_is_reminded_of_in_the_morning() {
    let mut w = whole(|_| {});
    let single =
        w.e.apply(
            &mut w.db,
            Command::CreateTask(TaskDraft {
                title: "Renew passport".into(),
                planned_at: Some(SunriseTime::all_day(date(2023, 11, 15))),
                ..Default::default()
            }),
        )
        .unwrap()
        .entity;
    let fired = |w: &Whole| -> Vec<(bool, String)> {
        reminders(
            &w.e,
            &w.db,
            NOW,
            NOW + 2 * DAY_MS,
            &ReminderSettings::default(),
        )
        .into_iter()
        .map(|r| (r.entity == single, r.fire_at.to_string()))
        .collect()
    };
    let mut at_eight = fired(&w);
    at_eight.sort();
    assert_eq!(
        at_eight,
        [
            (false, "2023-11-15T08:00:00Z".to_owned()),
            (false, "2023-11-16T08:00:00Z".to_owned()),
            (true, "2023-11-15T08:00:00Z".to_owned()),
        ]
    );
    super::day_schedule::sleep_at_one(&w.e, &mut w.db);
    assert!(
        fired(&w).iter().all(|(_, at)| at.ends_with("T07:15:00Z")),
        "a quarter of an hour after waking"
    );
}

/// Two devices can together leave an end at a time on a routine that is all
/// day, and a typed rule may stop at one. Either keeps its last day.
#[test]
fn a_whole_day_routine_that_stops_at_a_time_keeps_that_day() {
    let last = date(2023, 11, 16);
    let noon = SunriseTime::floating(last.at(12, 0, 0, 0));
    let ends = whole(|d| d.ends_at = Some(noon.clone()));
    let until = whole(|d| d.rrule.until = Some(noon.clone()));
    for w in [ends, until] {
        assert_eq!(w.stream().last(), Some(&SunriseTime::all_day(last)));
        let first = OccurrenceKey::from("2023-11-16T23:59");
        assert!(w.view().has_occurrence(&first));
    }
}
