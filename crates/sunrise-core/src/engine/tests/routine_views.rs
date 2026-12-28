//! What a routine shows, and the keys it is spoken of by (#1465): the core
//! supplies an occurrence's key and refuses one it did not, a skip can be
//! taken back, a deadline is an offset in civil time and is never lapsed, and
//! an occurrence generated before a context shift is shown under it.

use super::routine_merge::rule;
use super::*;
use sunrise_domain::{
    CivilOffset, OccurrenceKey, RoutineScope, RoutineView, ShiftDraft, ShiftPolicy,
};

struct Daily {
    e: Engine,
    db: Db,
    clock: Arc<FakeClock>,
    rid: EntityRef,
}

/// Daily from an hour from now, in UTC, with `edit` made to the draft.
fn daily(policy: RoutineCatchupPolicy, edit: impl FnOnce(&mut RoutineDraft)) -> Daily {
    let clock = Arc::new(FakeClock(PLMutex::new(NOW as u64)));
    let e = engine_clocked(clock.clone());
    let mut db = db();
    let mut d = routine_draft(
        stream_ref(5),
        "FREQ=DAILY",
        NOW + 3_600_000,
        policy,
        Vec::new(),
    );
    edit(&mut d);
    let rid = e.apply(&mut db, Command::CreateRoutine(d)).unwrap().entity;
    Daily { e, db, clock, rid }
}

impl Daily {
    fn try_apply(&mut self, cmd: Command) -> Result<CommandResult, EngineError> {
        self.e.apply(&mut self.db, cmd)
    }
    fn view(&self) -> RoutineView {
        routine_of(&self.e, &self.db, self.rid)
    }
    fn next(&self) -> OccurrenceKey {
        self.view().next.expect("an occurrence is coming").key
    }
    fn task(&self, key: &OccurrenceKey) -> Task {
        task_of(&self.e, &self.db, self.view().occurrence_task_id(key))
    }
    fn skip(&mut self, key: &OccurrenceKey) -> Result<CommandResult, EngineError> {
        let id = self.rid;
        self.try_apply(Command::SkipRoutineOccurrence {
            id,
            occurrence_key: key.clone(),
        })
    }
    fn unskip(&mut self, key: &OccurrenceKey) -> Result<CommandResult, EngineError> {
        let id = self.rid;
        self.try_apply(Command::UnskipRoutineOccurrence {
            id,
            occurrence_key: key.clone(),
        })
    }
    fn at_day(&self, day: i64) -> u64 {
        let now = (NOW + day * DAY_MS).cast_unsigned();
        set_clock(&self.clock, now);
        now
    }
    fn today(&self, now_ms: u64) -> Vec<Task> {
        match self
            .e
            .query(
                &self.db,
                Query::TodayView {
                    now_ms,
                    contexts: Vec::new(),
                },
            )
            .unwrap()
        {
            QueryResult::TodayView(rows) => rows.into_iter().map(|r| r.task).collect(),
            other => panic!("{other:?}"),
        }
    }
    fn stream(&self) -> Vec<Task> {
        match self
            .e
            .query(&self.db, Query::StreamTasks(stream_ref(5)))
            .unwrap()
        {
            QueryResult::StreamTasks(t) | QueryResult::Tasks(t) => t,
            other => panic!("{other:?}"),
        }
    }
}

/// A skip takes the key the view gave and gives it back; a key that is no
/// occurrence of the routine is refused before anything is written.
#[test]
fn a_skip_is_taken_back_and_a_stray_key_is_refused() {
    let mut d = daily(RoutineCatchupPolicy::Skip, |_| {});
    let key = d.next();
    let ops = op_count(&d.db);
    for stray in ["2001-01-01T09:00", "2023-11-15T09:00", "#1", "soon", ""] {
        let stray = OccurrenceKey::from(stray);
        assert!(matches!(d.skip(&stray), Err(EngineError::NotFound(_))));
        assert!(matches!(d.unskip(&stray), Err(EngineError::NotFound(_))));
    }
    assert!(
        matches!(d.unskip(&key), Err(EngineError::NotFound(_))),
        "it is not skipped"
    );
    assert_eq!(op_count(&d.db), ops);

    d.skip(&key).unwrap();
    assert!(d.task(&key).deleted);
    assert_ne!(d.next(), key);
    assert_eq!(d.view().skipped[0].key, key);
    let ops = op_count(&d.db);
    d.skip(&key).unwrap();
    assert_eq!(op_count(&d.db), ops, "a second skip writes nothing");

    d.unskip(&key).unwrap();
    assert!(!d.task(&key).deleted);
    assert_eq!(d.next(), key);
    assert!(d.view().skipped.is_empty());
    d.e.assert_rebuild_identity(&d.db);
}

/// An un-skip gives back an occurrence that has come due since: the catch-up
/// policy is not asked, for the user named it.
#[test]
fn an_unskip_gives_back_an_occurrence_that_is_past() {
    let mut d = daily(RoutineCatchupPolicy::Skip, |_| {});
    let key = d.next();
    d.skip(&key).unwrap();
    d.at_day(1);
    d.try_apply(Command::MaterializeRoutines {
        now_ms: (NOW + DAY_MS).cast_unsigned(),
    })
    .unwrap();
    d.unskip(&key).unwrap();
    assert!(!d.task(&key).deleted);
}

/// An un-skip gives back an occurrence whose task the user had deleted too:
/// they named it, and an older build's skip deleted the task the same way.
#[test]
fn an_unskip_gives_back_what_was_also_deleted() {
    let mut d = daily(RoutineCatchupPolicy::Skip, |_| {});
    let key = d.next();
    let id = d.view().occurrence_task_id(&key);
    d.try_apply(Command::DeleteTask(id)).unwrap();
    d.skip(&key).unwrap();
    d.unskip(&key).unwrap();
    assert!(!d.task(&key).deleted);
    d.e.assert_rebuild_identity(&d.db);
}

/// Each occurrence is due the offset after its own plan, in the plan's kind,
/// and a changed offset reaches the ones nobody edited.
#[test]
fn occurrences_carry_their_deadlines() {
    let mut d = daily(RoutineCatchupPolicy::Skip, |d| {
        d.template.target_offset = CivilOffset::parse("1@12:00");
        d.template.hard_due_offset = CivilOffset::parse("2");
    });
    let key = d.next();
    let day = key.civil().unwrap().date();
    let after = |n: i64| day.checked_add(jiff::Span::new().days(n)).unwrap();
    let t = d.task(&key);
    let noon = |n| after(n).at(12, 0, 0, 0);
    let target = t.target_at.clone().unwrap();
    assert_eq!(
        target.resolve_in(&jiff::tz::TimeZone::UTC),
        SunriseTime::zoned(noon(1), "UTC").resolve_in(&jiff::tz::TimeZone::UTC)
    );
    assert_eq!(t.hard_due_at, Some(SunriseTime::all_day(after(2))));

    let mut template = d.view().routine.template;
    template.target_offset = None;
    template.hard_due_offset = CivilOffset::parse("3");
    let id = d.rid;
    d.try_apply(Command::UpdateRoutine {
        id,
        scope: RoutineScope::All,
        patch: RoutinePatch {
            template: Some(template),
            ..Default::default()
        },
    })
    .unwrap();
    let t = d.task(&key);
    assert_eq!(t.target_at, None);
    assert_eq!(t.hard_due_at, Some(SunriseTime::all_day(after(3))));
    d.e.assert_rebuild_identity(&d.db);
}

/// An occurrence with a hard deadline is missed, not lapsed: it stays in
/// Today, late, under a policy that would hide it, whether it was generated
/// before it came due or after.
#[test]
fn an_occurrence_with_a_hard_deadline_stays_until_it_is_done() {
    for policy in [RoutineCatchupPolicy::Skip, RoutineCatchupPolicy::Merge] {
        let mut d = daily(policy.clone(), |d| {
            d.template.hard_due_offset = CivilOffset::parse("1");
        });
        let first = d.next();
        // Past the daily horizon, so the last of these were never generated.
        let now = d.at_day(20);
        d.try_apply(Command::MaterializeRoutines { now_ms: now })
            .unwrap();
        let shown = d.today(now).len();
        assert!(shown >= 20, "{policy:?}: {shown}");
        assert!(d.today(now).iter().any(|t| t.id == d.task(&first).id));
        let id = d.task(&first).id;
        d.try_apply(Command::CompleteTask(id)).unwrap();
        assert!(!d.today(now).iter().any(|t| t.id == id));
    }
}

/// Start a shift now, for the next three days, in `zone`.
fn trip(d: &mut Daily, zone: Option<&str>) -> EntityRef {
    d.try_apply(Command::CreateShift(ShiftDraft {
        name: "Trip".into(),
        starts_at: Some(ms_to_ts(NOW)),
        ends_at: Some(ms_to_ts(NOW + 3 * DAY_MS)),
        zone: zone.map(str::to_owned),
        place: None,
        primary_streams: BTreeSet::new(),
        primary_contexts: BTreeSet::new(),
    }))
    .unwrap()
    .entity
}

fn set_policy(d: &mut Daily, policy: ShiftPolicy) {
    let id = d.rid;
    d.try_apply(Command::UpdateRoutine {
        id,
        scope: RoutineScope::All,
        patch: RoutinePatch {
            shift_policy: Some(policy),
            ..Default::default()
        },
    })
    .unwrap();
}

/// An occurrence generated before a shift started is shown as the routine's
/// policy has it while the shift covers it: gone under `pause` and `skip`,
/// planned in the shift's zone under `shift_tz`, and as it was under
/// `unchanged`. The rows are not written, so it is back once the shift is
/// deleted (ADR-0073 §4).
#[test]
fn occurrences_from_before_a_shift_are_shown_under_it() {
    for policy in [ShiftPolicy::Pause, ShiftPolicy::Skip] {
        let mut d = daily(RoutineCatchupPolicy::Queue, |_| {});
        if policy != ShiftPolicy::Pause {
            set_policy(&mut d, policy.clone());
        }
        let before = d.stream();
        let covered = d.task(&d.next()).id;
        let shift = trip(&mut d, None);
        let during = d.stream();
        assert_eq!(during.len(), before.len() - 3, "{policy:?}");
        assert!(!during.iter().any(|t| t.id == covered));
        assert_eq!(
            d.view().skipped.iter().filter(|s| s.by_shift).count(),
            if policy == ShiftPolicy::Skip { 3 } else { 0 }
        );
        d.try_apply(Command::DeleteShift(shift)).unwrap();
        assert_eq!(d.stream(), before, "{policy:?}");
    }

    let mut d = daily(RoutineCatchupPolicy::Queue, |_| {});
    set_policy(&mut d, ShiftPolicy::ShiftTz);
    // Tomorrow's: today's wall-clock time in Tokyo is already over.
    let (id, _) = occurrence_tasks(&d.view(), 2)[1];
    let stored = task_of(&d.e, &d.db, id).planned_at.unwrap();
    let SunriseTime::Zoned { civil, .. } = stored else {
        panic!("{stored:?}")
    };
    let shift = trip(&mut d, Some("Asia/Tokyo"));
    let shown = |d: &Daily| {
        d.stream()
            .into_iter()
            .find(|t| t.id == id)
            .unwrap()
            .planned_at
    };
    assert_eq!(shown(&d), Some(SunriseTime::zoned(civil, "Asia/Tokyo")));
    d.try_apply(Command::DeleteShift(shift)).unwrap();
    assert_eq!(shown(&d), Some(stored));

    let mut d = daily(RoutineCatchupPolicy::Queue, |_| {});
    set_policy(&mut d, ShiftPolicy::Unchanged);
    let before = d.stream();
    trip(&mut d, None);
    assert_eq!(d.stream(), before);
}

/// An occurrence the user edited is theirs: a shift does not hide it.
#[test]
fn a_shift_does_not_hide_an_edited_occurrence() {
    let mut d = daily(RoutineCatchupPolicy::Queue, |_| {});
    let id = d.task(&d.next()).id;
    d.try_apply(Command::UpdateTask {
        id,
        patch: TaskPatch {
            title: Some("Mine".into()),
            ..Default::default()
        },
    })
    .unwrap();
    trip(&mut d, None);
    assert!(d.stream().iter().any(|t| t.id == id));
}

/// The tasks of `d`'s routine that a plan made at `now_ms` reminds of in the
/// three days after it, and the ones with a deadline to be reminded of.
fn reminded(d: &Daily, now_ms: u64) -> (Vec<EntityRef>, Vec<EntityRef>) {
    let now = now_ms.cast_signed();
    let due = reminders(
        &d.e,
        &d.db,
        now,
        now + 3 * DAY_MS,
        &ReminderSettings::default(),
    );
    let deadlines = d.e.deadline_candidates(&d.db).unwrap();
    (
        due.into_iter().map(|i| i.entity).collect(),
        deadlines.into_iter().map(|c| c.task).collect(),
    )
}

/// A reminder follows its occurrence: gone with a skip, back with an un-skip,
/// and replaced by the new rule's when the routine changes.
#[test]
fn reminders_follow_a_skip_an_unskip_and_a_new_rule() {
    let mut d = daily(RoutineCatchupPolicy::Skip, |d| {
        d.template.hard_due_offset = CivilOffset::parse("1");
    });
    let now = NOW.cast_unsigned();
    let key = d.next();
    let id = d.task(&key).id;
    let before = reminded(&d, now);
    assert_eq!(before.0.len(), 3);
    assert_eq!(before.0[0], id);
    assert!(before.1.contains(&id));

    d.skip(&key).unwrap();
    let (due, deadlines) = reminded(&d, now);
    assert_eq!(due, before.0[1..]);
    assert!(!deadlines.contains(&id));
    d.unskip(&key).unwrap();
    assert_eq!(reminded(&d, now), before);

    let rid = d.rid;
    d.try_apply(Command::UpdateRoutine {
        id: rid,
        scope: RoutineScope::All,
        patch: rule("FREQ=DAILY;INTERVAL=2"),
    })
    .unwrap();
    let (due, deadlines) = reminded(&d, now);
    assert_eq!(due, [before.0[0], before.0[2]]);
    assert!(!deadlines.contains(&before.0[1]));
}

/// A missed occurrence with a hard deadline is late, not lapsed: its plan does
/// not ring again, and its deadline still does. One a context shift holds back
/// has neither.
#[test]
fn a_late_occurrence_keeps_its_deadline_reminder_and_a_held_one_has_none() {
    let d = daily(RoutineCatchupPolicy::Skip, |d| {
        d.template.hard_due_offset = CivilOffset::parse("2");
    });
    let id = d.task(&d.next()).id;
    let now = d.at_day(1);
    let (due, deadlines) = reminded(&d, now);
    assert!(!due.contains(&id), "its time is past");
    assert!(deadlines.contains(&id), "it is late, with a day to go");

    let mut d = daily(RoutineCatchupPolicy::Skip, |d| {
        d.template.hard_due_offset = CivilOffset::parse("2");
    });
    let id = d.task(&d.next()).id;
    let shift = trip(&mut d, None);
    let (due, deadlines) = reminded(&d, NOW.cast_unsigned());
    assert!(!due.contains(&id) && !deadlines.contains(&id));
    d.try_apply(Command::DeleteShift(shift)).unwrap();
    let (due, deadlines) = reminded(&d, NOW.cast_unsigned());
    assert!(due.contains(&id) && deadlines.contains(&id));
}
