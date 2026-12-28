//! A routine with no time of day (#1480): each occurrence is a day, there from
//! the day it is made for until that day is over.

use super::*;
use jiff::civil::{date, time, Date};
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
