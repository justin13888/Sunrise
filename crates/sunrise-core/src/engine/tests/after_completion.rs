//! Routines that repeat after they were last done (ADR-0082, #1465): one
//! occurrence is open at a time, whatever resolves it brings the next, on
//! every path a task is written by, and devices that do so apart make the
//! same one.

use super::field_merge::{emit_patch, patch, set, text};
use super::*;
use ciborium::value::Value;
use sunrise_domain::{CivilOffset, CompletionUnit, OccurrenceKey, RoutineScope, RoutineView};

const ROOT: [u8; 32] = [0x65; 32];

/// The first due now, and each later one `days` after the one before was
/// done.
fn draft(days: u32) -> RoutineDraft {
    let mut d = routine_draft(
        stream_ref(5),
        "FREQ=DAILY",
        NOW,
        RoutineCatchupPolicy::Skip,
        Vec::new(),
    );
    d.rrule = RRule::after_completion(days, CompletionUnit::Day);
    d
}

struct One {
    e: Engine,
    db: Db,
    clock: Arc<FakeClock>,
    rid: EntityRef,
}

fn one(days: u32) -> One {
    let clock = Arc::new(FakeClock(PLMutex::new(NOW as u64)));
    let e = engine_clocked(clock.clone());
    let mut db = db();
    let rid = e
        .apply(&mut db, Command::CreateRoutine(draft(days)))
        .unwrap()
        .entity;
    One { e, db, clock, rid }
}

/// Every occurrence of `rid` still there, by place, with its state.
fn places(e: &Engine, db: &Db, rid: EntityRef) -> Vec<(u32, TaskState)> {
    let r = routine_of(e, db, rid);
    Engine::places_in(db.conn(), &r)
        .unwrap()
        .into_iter()
        .filter(|(_, t)| !t.deleted)
        .map(|(n, t)| (n, t.state))
        .collect()
}

impl One {
    fn at_day(&self, day: i64) {
        set_clock(&self.clock, (NOW + day * DAY_MS).cast_unsigned());
    }
    fn apply(&mut self, cmd: Command) {
        self.e.apply(&mut self.db, cmd).unwrap();
    }
    fn view(&self) -> RoutineView {
        routine_of(&self.e, &self.db, self.rid)
    }
    fn id(&self, place: u32) -> EntityRef {
        self.view()
            .occurrence_task_id(&OccurrenceKey::of_place(place))
    }
    fn task(&self, place: u32) -> Task {
        task_of(&self.e, &self.db, self.id(place))
    }
    fn places(&self) -> Vec<(u32, TaskState)> {
        places(&self.e, &self.db, self.rid)
    }
    /// The day of `place`'s plan, counted from today.
    fn day(&self, place: u32) -> i64 {
        let at = self.task(place).planned_at.unwrap();
        (at.resolve_in(&jiff::tz::TimeZone::UTC)
            .unwrap()
            .as_millisecond()
            - NOW)
            / DAY_MS
    }
    fn update(&mut self, patch: RoutinePatch) {
        let id = self.rid;
        self.apply(Command::UpdateRoutine {
            id,
            scope: RoutineScope::All,
            patch,
        });
    }
}

use TaskState::{Cancelled, Done, Todo};

fn set_state(id: EntityRef, state: TaskState) -> Command {
    Command::UpdateTask {
        id,
        patch: TaskPatch {
            state: Some(state),
            ..Default::default()
        },
    }
}

/// The first is at the anchor, and each completion brings the next that many
/// days after the day it was done, not after the day it was due.
#[test]
fn each_completion_brings_the_next() {
    let mut o = one(3);
    assert_eq!(o.places(), [(1, Todo)]);
    assert_eq!(o.view().next.unwrap().key.as_str(), "#1");
    o.at_day(2);
    let first = o.id(1);
    o.apply(Command::CompleteTask(first));
    assert_eq!(o.places(), [(1, Done), (2, Todo)]);
    assert_eq!(o.day(2), 5, "three days after it was done");
    // Generation has nothing to add.
    o.apply(Command::MaterializeRoutines {
        now_ms: (NOW + 2 * DAY_MS).cast_unsigned(),
    });
    assert_eq!(o.places().len(), 2);
    o.e.assert_rebuild_identity(&o.db);
}

/// A command that resolves the open occurrence.
type Way = fn(&One) -> Command;

/// Dropping, deleting, skipping, and a bulk or triage write each resolve the
/// open occurrence, so each is followed by the next.
#[test]
fn whatever_resolves_the_open_occurrence_brings_the_next() {
    let ways: [(&str, Way); 5] = [
        ("drop", |o| set_state(o.id(1), Cancelled)),
        ("delete", |o| Command::DeleteTask(o.id(1))),
        ("skip", |o| Command::SkipRoutineOccurrence {
            id: o.rid,
            occurrence_key: "#1".into(),
        }),
        ("bulk", |o| {
            Command::BulkTasks(vec![crate::commands::BulkTaskItem::of_command(
                &Command::CompleteTask(o.id(1)),
            )
            .unwrap()])
        }),
        ("triage", |o| Command::Triage {
            ids: vec![o.id(1)],
            action: sunrise_domain::TriageAction::AlreadyDone {
                completed_at: SunriseTime::instant(ms_to_ts(NOW)),
            },
        }),
    ];
    for (name, way) in ways {
        let mut o = one(3);
        let cmd = way(&o);
        o.apply(cmd);
        assert_eq!(o.places().last(), Some(&(2, Todo)), "{name}");
        assert_eq!(o.day(2), 3, "{name}");
        o.e.assert_rebuild_identity(&o.db);
    }
}

/// Reopening the one last completed takes the next back, unless the user has
/// worked on it; completing it again gives the same one back.
#[test]
fn reopening_takes_the_next_back_while_it_is_untouched() {
    let mut o = one(3);
    let first = o.id(1);
    o.apply(Command::CompleteTask(first));
    o.apply(set_state(first, Todo));
    assert_eq!(o.places(), [(1, Todo)]);
    o.at_day(1);
    o.apply(Command::CompleteTask(first));
    assert_eq!(o.places(), [(1, Done), (2, Todo)]);
    assert_eq!(o.day(2), 4, "re-planned from the new completion");

    let second = o.id(2);
    o.apply(Command::UpdateTask {
        id: second,
        patch: TaskPatch {
            title: Some("Mine".into()),
            ..Default::default()
        },
    });
    o.apply(set_state(first, Todo));
    assert_eq!(o.places(), [(1, Todo), (2, Todo)], "a touched one is kept");
    // Completing the reopened one makes no third.
    o.apply(Command::CompleteTask(first));
    assert_eq!(o.places().len(), 2);
}

/// Places are numbers: the tenth follows the ninth, and `#10` is after `#2`.
#[test]
fn the_tenth_occurrence_follows_the_ninth() {
    let mut o = one(1);
    for n in 1..=11 {
        o.at_day(i64::from(n));
        let id = o.id(n);
        o.apply(Command::CompleteTask(id));
        assert_eq!(o.places().last(), Some(&(n + 1, Todo)), "after #{n}");
    }
    let v = o.view();
    assert_eq!(v.next.unwrap().key.as_str(), "#12");
    assert_eq!(v.streak.streak_counter, 11);
}

/// A skip is given back by reopening the occurrence, and only one of the
/// routine's own open occurrence can be skipped.
#[test]
fn a_skip_and_an_unskip() {
    let mut o = one(3);
    let id = o.rid;
    for key in ["#2", "#0", "2026-01-01T09:00", ""] {
        assert!(matches!(
            o.e.apply(
                &mut o.db,
                Command::SkipRoutineOccurrence {
                    id,
                    occurrence_key: key.into()
                }
            ),
            Err(EngineError::NotFound(_))
        ));
    }
    let skip = Command::SkipRoutineOccurrence {
        id,
        occurrence_key: "#1".into(),
    };
    o.apply(skip);
    assert_eq!(o.places(), [(1, Cancelled), (2, Todo)]);
    let skipped: Vec<_> = o.view().skipped.into_iter().map(|s| s.key).collect();
    assert_eq!(skipped, [OccurrenceKey::of_place(1)]);
    o.apply(Command::UnskipRoutineOccurrence {
        id,
        occurrence_key: "#1".into(),
    });
    assert_eq!(o.places(), [(1, Todo)]);
    assert!(o.view().skipped.is_empty());
    o.e.assert_rebuild_identity(&o.db);
}

/// A paused routine makes no next until it resumes, and then no earlier than
/// the day it does.
#[test]
fn a_paused_routine_makes_its_next_when_it_resumes() {
    let mut o = one(3);
    let pause = |on| RoutinePatch {
        paused: Some(on),
        ..Default::default()
    };
    o.update(pause(true));
    assert_eq!(o.places(), [(1, Todo)], "a pause takes nothing back");
    let first = o.id(1);
    o.apply(Command::CompleteTask(first));
    assert_eq!(o.places(), [(1, Done)], "nothing follows while paused");
    o.at_day(30);
    o.update(pause(false));
    assert_eq!(o.places(), [(1, Done), (2, Todo)]);
    assert_eq!(o.day(2), 30);
}

/// A change of kind ends the series and begins another: the streak and the
/// skips go, the old kind's untouched occurrences are taken back, and the new
/// one begins no earlier than today.
#[test]
fn a_change_of_kind_begins_a_new_series() {
    let clock = Arc::new(FakeClock(PLMutex::new(NOW as u64)));
    let e = engine_clocked(clock.clone());
    let mut db = db();
    let (rid, occ) = seed_routine(&e, &mut db);
    let ahead = occurrence_tasks(&routine_of(&e, &db, rid), 8).split_off(5);
    e.apply(&mut db, Command::CompleteTask(occ[0].0)).unwrap();
    set_clock(&clock, (NOW + 5 * DAY_MS).cast_unsigned());
    let change = |rrule: RRule| Command::UpdateRoutine {
        id: rid,
        scope: RoutineScope::All,
        patch: RoutinePatch {
            rrule: Some(rrule),
            ..Default::default()
        },
    };
    e.apply(
        &mut db,
        change(RRule::after_completion(2, CompletionUnit::Week)),
    )
    .unwrap();
    let v = routine_of(&e, &db, rid);
    assert_eq!(v.streak.streak_counter, 0);
    assert_eq!(v.next.as_ref().unwrap().key.as_str(), "#1");
    assert!(v.next.unwrap().at.as_millisecond() >= NOW + 4 * DAY_MS);
    for (id, _) in &ahead {
        assert!(task_of(&e, &db, *id).deleted, "off the new series");
    }
    assert_eq!(places(&e, &db, rid), [(1, Todo)]);

    e.apply(&mut db, change(RRule::parse("FREQ=DAILY").unwrap()))
        .unwrap();
    let v = routine_of(&e, &db, rid);
    let next = v.next.clone().unwrap();
    assert_ne!(next.key.as_str(), "#1");
    assert!(!task_of(&e, &db, v.occurrence_task_id(&next.key)).deleted);
    assert!(
        task_of(&e, &db, v.occurrence_task_id(&"#1".into())).deleted,
        "the open one is not a calendar occurrence"
    );
    e.assert_rebuild_identity(&db);
}

/// A changed interval re-plans the open occurrence from the last completion.
#[test]
fn a_new_interval_replans_the_open_occurrence() {
    let mut o = one(3);
    let first = o.id(1);
    o.apply(Command::CompleteTask(first));
    assert_eq!(o.day(2), 3);
    o.update(RoutinePatch {
        rrule: Some(RRule::after_completion(10, CompletionUnit::Day)),
        ..Default::default()
    });
    assert_eq!(o.places(), [(1, Done), (2, Todo)]);
    assert_eq!(o.day(2), 10);
    o.e.assert_rebuild_identity(&o.db);
}

/// The open occurrence is never a backlog: it stays in Today under every
/// catch-up policy, and it is the one the routine names as next.
#[test]
fn an_overdue_occurrence_does_not_lapse() {
    let o = one(3);
    o.at_day(20);
    let today = |o: &One| match o
        .e
        .query(
            &o.db,
            Query::TodayView {
                now_ms: (NOW + 20 * DAY_MS).cast_unsigned(),
                contexts: Vec::new(),
            },
        )
        .unwrap()
    {
        QueryResult::TodayView(rows) => rows.into_iter().map(|r| r.task).collect::<Vec<_>>(),
        other => panic!("{other:?}"),
    };
    assert!(today(&o).iter().any(|t| t.id == o.id(1)));
    assert_eq!(o.view().next.unwrap().at.as_millisecond(), NOW);
}

/// Two devices complete the same occurrence before hearing of each other, on
/// different days: one next occurrence, the same on both.
#[test]
fn two_devices_make_the_same_next_occurrence() {
    let mut p = synced_pair(ROOT, true);
    let rid =
        p.ea.apply(&mut p.dba, Command::CreateRoutine(draft(3)))
            .unwrap()
            .entity;
    sync(&mut p);
    let first = routine_of(&p.ea, &p.dba, rid).occurrence_task_id(&"#1".into());
    set_clock(&p.ca, (NOW + DAY_MS).cast_unsigned());
    p.ea.apply(&mut p.dba, Command::CompleteTask(first))
        .unwrap();
    set_clock(&p.cb, (NOW + 2 * DAY_MS).cast_unsigned());
    p.eb.apply(&mut p.dbb, Command::CompleteTask(first))
        .unwrap();
    set_clock(&p.ca, (NOW + 2 * DAY_MS).cast_unsigned());
    sync(&mut p);
    let both = [(&p.ea, &p.dba), (&p.eb, &p.dbb)];
    for (e, db) in both {
        assert_eq!(places(e, db, rid), [(1, Done), (2, Todo)]);
        e.assert_rebuild_identity(db);
    }
    let [a, b] = both.map(|(e, db)| {
        let r = routine_of(e, db, rid);
        (task_of(e, db, r.occurrence_task_id(&"#2".into())), r)
    });
    assert_eq!(a.0, b.0);
    assert_eq!(a.1.routine, b.1.routine);
    assert_eq!(a.1.streak.streak_counter, 1, "completed once");
}

/// A build that does not know the rule completes the open occurrence without
/// making the next: generation here does.
#[test]
fn a_completion_from_an_older_build_is_followed_by_generation() {
    let mut o = one(3);
    let first = o.id(1);
    let done = patch(
        first,
        false,
        vec![
            ("state", set(text("done"))),
            (
                "completed_at",
                set(Value::serialized(&SunriseTime::instant(ms_to_ts(NOW))).unwrap()),
            ),
        ],
    );
    emit_patch(&o.e, &mut o.db, stream_ref(5).bytes(), &done);
    assert_eq!(o.places(), [(1, Done)]);
    o.apply(Command::MaterializeRoutines { now_ms: T0 });
    assert_eq!(o.places(), [(1, Done), (2, Todo)]);
}

/// A device that has not said it knows the rule refuses it, by the feature.
#[test]
fn it_is_refused_while_a_paired_device_does_not_know_it() {
    let mut p = synced_pair(ROOT, false);
    assert!(matches!(
        p.ea.apply(&mut p.dba, Command::CreateRoutine(draft(3))),
        Err(EngineError::FeatureUnsupportedByDevices { .. })
    ));
    let mut d = draft(3);
    d.rrule = RRule::parse("FREQ=DAILY").unwrap();
    d.template.hard_due_offset = Some(CivilOffset::new(1, None));
    assert!(matches!(
        p.ea.apply(&mut p.dba, Command::CreateRoutine(d.clone())),
        Err(EngineError::FeatureUnsupportedByDevices { .. })
    ));
    d.template.hard_due_offset = None;
    p.ea.apply(&mut p.dba, Command::CreateRoutine(d)).unwrap();
}
