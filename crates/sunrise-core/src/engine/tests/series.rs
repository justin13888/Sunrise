//! A routine's series (#331, `docs/02-domain/routines-and-recurrence.md`
//! §Edit scope, §Template propagation, §Catch-up for occurrences already
//! materialized, §Scheduling constraints on occurrences): edit scopes and
//! the split, template propagation to untouched occurrences, catch-up over
//! occurrences generated earlier, and the hard-constraint flag.

use super::*;
use sunrise_domain::{OccurrenceKey, RoutineScope};

const ROOT_331: [u8; 32] = [0x31; 32];

/// The routine every test here starts from: daily at `NOW + 1h` in UTC,
/// with the given catch-up policy, materialized over its 14-day horizon.
fn daily(e: &Engine, db: &mut Db, policy: RoutineCatchupPolicy) -> (EntityRef, Vec<OccurrenceKey>) {
    let draft = routine_draft(
        stream_ref(5),
        "FREQ=DAILY",
        NOW + 3_600_000,
        policy,
        Vec::new(),
    );
    let rid = e.apply(db, Command::CreateRoutine(draft)).unwrap().entity;
    let r = routine_of(e, db, rid);
    let keys = r
        .occurrences_in(
            (ms_to_ts(NOW), ms_to_ts(NOW + 14 * DAY_MS)),
            &jiff::tz::TimeZone::UTC,
        )
        .unwrap()
        .into_iter()
        .map(|o| o.key)
        .collect();
    (rid, keys)
}

fn task(db: &Db, id: EntityRef) -> Task {
    read_task(db.conn(), id.bytes())
        .unwrap()
        .expect("projected")
}

fn stored(db: &Db, rid: EntityRef) -> Routine {
    crate::engine::routine::read_routine(db.conn(), rid.bytes())
        .unwrap()
        .expect("projected")
}

/// Every live task of the series rooted at `root`, by id.
fn live_series(db: &Db, routines: &[EntityRef]) -> Vec<Task> {
    let mut out = Vec::new();
    for r in routines {
        let mut stmt = db
            .conn()
            .prepare("SELECT id FROM tasks WHERE routine_id = ? AND deleted = 0 ORDER BY id")
            .unwrap();
        let ids: Vec<Vec<u8>> = stmt
            .query_map(params![&r.bytes()[..]], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        for raw in ids {
            out.push(task(db, EntityRef::new(EntityKind::Task, blob16(&raw))));
        }
    }
    out.sort_by_key(|t| t.id);
    out
}

fn title_patch(r: &Routine, title: &str) -> RoutinePatch {
    let mut template = r.template.clone();
    template.title = title.into();
    RoutinePatch {
        template: Some(template),
        ..Default::default()
    }
}

fn edit(
    e: &Engine,
    db: &mut Db,
    rid: EntityRef,
    scope: RoutineScope,
    patch: RoutinePatch,
) -> CommandResult {
    e.apply(
        db,
        Command::UpdateRoutine {
            id: rid,
            scope,
            patch,
        },
    )
    .unwrap()
}

fn retitle_task(e: &Engine, db: &mut Db, id: EntityRef, title: &str) {
    e.apply(
        db,
        Command::UpdateTask {
            id,
            patch: TaskPatch {
                title: Some(title.into()),
                ..Default::default()
            },
        },
    )
    .unwrap();
}

fn titles(e: &Engine, db: &Db, q: Query) -> Vec<String> {
    match e.query(db, q).unwrap() {
        QueryResult::Tasks(ts) | QueryResult::StreamTasks(ts) => {
            ts.into_iter().map(|t| t.title).collect()
        }
        other => panic!("{other:?}"),
    }
}

// ---- edit scope: this and future ----

/// Two replicas that fold field ops.
fn pair(advertise: bool) -> Pair {
    synced_pair(ROOT_331, advertise)
}

// ---- edit scope: this ----

/// An edit of one occurrence is written onto its task only, as a user's
/// edit, so a later template edit of the series leaves it alone.
#[test]
fn an_edit_of_this_occurrence_touches_only_its_task() {
    let e = engine();
    let mut db = db();
    let (rid, keys) = daily(&e, &mut db, RoutineCatchupPolicy::Skip);
    let r = stored(&db, rid);
    let res = edit(
        &e,
        &mut db,
        rid,
        RoutineScope::This {
            key: keys[1].clone(),
        },
        title_patch(&r, "Just this once"),
    );
    let one = r.occurrence_task_id(&keys[1]);
    assert_eq!(res.entity, one);
    assert_eq!(task(&db, one).title, "Just this once");
    assert_eq!(
        task(&db, r.occurrence_task_id(&keys[2])).title,
        "Water plants"
    );
    assert_eq!(stored(&db, rid).template.title, "Water plants");

    edit(
        &e,
        &mut db,
        rid,
        RoutineScope::All,
        title_patch(&r, "Water"),
    );
    assert_eq!(task(&db, one).title, "Just this once");
    assert_eq!(task(&db, r.occurrence_task_id(&keys[2])).title, "Water");
    e.assert_rebuild_identity(&db);
}

/// A deadline set on one occurrence is that occurrence's: the routine and its
/// others have none.
#[test]
fn an_edit_of_this_occurrence_can_give_it_a_deadline() {
    let e = engine();
    let mut db = db();
    let (rid, keys) = daily(&e, &mut db, RoutineCatchupPolicy::Skip);
    let r = stored(&db, rid);
    let mut patch = title_patch(&r, "Water plants");
    patch.template.as_mut().unwrap().hard_due_offset =
        Some(sunrise_domain::CivilOffset::new(2, None));
    let key = keys[1].clone();
    let res = edit(&e, &mut db, rid, RoutineScope::This { key }, patch);
    let day = keys[1].civil().unwrap().date();
    assert_eq!(
        task(&db, res.entity).hard_due_at,
        Some(SunriseTime::all_day(
            day.checked_add(jiff::Span::new().days(2)).unwrap()
        ))
    );
    assert_eq!(task(&db, r.occurrence_task_id(&keys[2])).hard_due_at, None);
    assert_eq!(stored(&db, rid).template.hard_due_offset, None);
}

/// An edit of one occurrence moves its plan and keeps its key; one not
/// generated yet is generated first.
#[test]
fn an_edit_of_a_far_occurrence_generates_it_and_moves_its_plan() {
    let e = engine();
    let mut db = db();
    let (rid, keys) = daily(&e, &mut db, RoutineCatchupPolicy::Skip);
    let r = stored(&db, rid);
    let last = keys.last().unwrap().civil().unwrap();
    let far = last.checked_add(jiff::Span::new().days(30)).unwrap();
    let far_key = OccurrenceKey::from(format!(
        "{}T{:02}:{:02}",
        far.date(),
        far.hour(),
        far.minute()
    ));
    let moved = far.checked_add(jiff::Span::new().hours(2)).unwrap();
    let res = edit(
        &e,
        &mut db,
        rid,
        RoutineScope::This {
            key: far_key.clone(),
        },
        RoutinePatch {
            starts_at: Some(SunriseTime::zoned(moved, "UTC")),
            ..Default::default()
        },
    );
    assert_eq!(res.entity, r.occurrence_task_id(&far_key));
    let t = task(&db, res.entity);
    assert_eq!(t.planned_at, Some(SunriseTime::zoned(moved, "UTC")));
    assert_eq!(t.routine_id, Some(rid));
}

/// An edit of one occurrence carries only what one task can: a rule change
/// is refused.
#[test]
fn an_edit_of_this_occurrence_refuses_a_rule_change() {
    let e = engine();
    let mut db = db();
    let (rid, keys) = daily(&e, &mut db, RoutineCatchupPolicy::Skip);
    let ops = op_count(&db);
    let err = e
        .apply(
            &mut db,
            Command::UpdateRoutine {
                id: rid,
                scope: RoutineScope::This {
                    key: keys[1].clone(),
                },
                patch: RoutinePatch {
                    rrule: Some(RRule::parse("FREQ=WEEKLY").unwrap()),
                    ..Default::default()
                },
            },
        )
        .unwrap_err();
    assert_invalid(
        &err,
        "an edit of one occurrence sets only the template, the time and the constraints",
    );
    assert_eq!(op_count(&db), ops);
}

// ---- template propagation ----

/// A template edit of the whole series reaches every untouched open
/// occurrence and leaves the edited, started and completed ones as they
/// are. A propagation is the routine engine's own write, so an occurrence it
/// reached is still untouched and a second edit reaches it again.
#[test]
fn a_template_edit_reaches_untouched_occurrences_and_leaves_edited_ones() {
    let e = engine();
    let mut db = db();
    let (rid, keys) = daily(&e, &mut db, RoutineCatchupPolicy::Skip);
    let r = stored(&db, rid);
    let ids: Vec<EntityRef> = keys.iter().map(|k| r.occurrence_task_id(k)).collect();
    retitle_task(&e, &mut db, ids[1], "Mine");
    e.apply(&mut db, Command::CompleteTask(ids[2])).unwrap();

    let mut patch = title_patch(&r, "Water the garden");
    patch.template.as_mut().unwrap().priority = Some(2);
    edit(&e, &mut db, rid, RoutineScope::All, patch);

    let edited = task(&db, ids[1]);
    assert_eq!((edited.title.as_str(), edited.priority), ("Mine", None));
    let done = task(&db, ids[2]);
    assert_eq!((done.title.as_str(), done.priority), ("Water plants", None));
    for id in [ids[0], ids[3], ids[9]] {
        let t = task(&db, id);
        assert_eq!(
            (t.title.as_str(), t.priority),
            ("Water the garden", Some(2))
        );
    }

    let again = title_patch(&stored(&db, rid), "Water");
    edit(&e, &mut db, rid, RoutineScope::All, again);
    assert_eq!(task(&db, ids[3]).title, "Water");
    assert_eq!(task(&db, ids[1]).title, "Mine");
    e.assert_rebuild_identity(&db);
}

/// A propagation is generated: a concurrent user edit of the same
/// occurrence on another device beats it (ADR-0065 §3).
#[test]
fn a_concurrent_user_edit_beats_a_propagation() {
    let mut p = pair(true);
    let (rid, keys) = daily(&p.ea, &mut p.dba, RoutineCatchupPolicy::Skip);
    sync(&mut p);
    let r = stored(&p.dba, rid);
    let id = r.occurrence_task_id(&keys[3]);
    edit(
        &p.ea,
        &mut p.dba,
        rid,
        RoutineScope::All,
        title_patch(&r, "Template"),
    );
    retitle_task(&p.eb, &mut p.dbb, id, "User");
    sync(&mut p);
    assert_eq!(task(&p.dba, id).title, "User");
    assert_eq!(task(&p.dbb, id).title, "User");
}

// ---- catch-up over occurrences generated earlier ----

/// The routine's first five occurrences are past their grace window at
/// `late`, generated while they were still ahead and left open.
fn late() -> u64 {
    (NOW + 5 * DAY_MS + 2 * 3_600_000) as u64
}

fn today(e: &Engine, db: &Db) -> Vec<Task> {
    match e
        .query(
            db,
            Query::Today {
                now_ms: late(),
                contexts: Vec::new(),
            },
        )
        .unwrap()
    {
        QueryResult::Tasks(ts) => ts,
        other => panic!("{other:?}"),
    }
}

fn shown(tasks: &[Task], id: EntityRef) -> Option<&str> {
    tasks.iter().find(|t| t.id == id).map(|t| t.title.as_str())
}

fn lapsed(e: &Engine, db: &Db) -> Vec<EntityRef> {
    match e
        .query(db, Query::LapsedOccurrences { now_ms: late() })
        .unwrap()
    {
        QueryResult::Tasks(ts) => ts.into_iter().map(|t| t.id).collect(),
        other => panic!("{other:?}"),
    }
}

/// `skip`: every occurrence generated earlier and left open past its grace
/// window lapses, in Today and in the stream's list; an occurrence the user
/// edited is not open in this sense and stays.
#[test]
fn catch_up_skip_lapses_past_open_occurrences_generated_earlier() {
    let clock = Arc::new(FakeClock(PLMutex::new(T0)));
    let e = engine_seeded(ROOT_331, [3u8; 32], clock.clone());
    let mut db = db_root(ROOT_331);
    let (rid, keys) = daily(&e, &mut db, RoutineCatchupPolicy::Skip);
    let r = stored(&db, rid);
    let ids: Vec<EntityRef> = keys.iter().map(|k| r.occurrence_task_id(k)).collect();
    retitle_task(&e, &mut db, ids[1], "Kept");
    set_clock(&clock, late());

    let lapsed = lapsed(&e, &db);
    assert_eq!(lapsed, vec![ids[0], ids[2], ids[3], ids[4]]);
    let now = today(&e, &db);
    assert_eq!(shown(&now, ids[1]), Some("Kept"));
    assert_eq!(
        shown(&now, ids[5]),
        Some("Water plants"),
        "inside its grace window"
    );
    for id in &lapsed {
        assert_eq!(shown(&now, *id), None);
    }
    // Nor are they in the triage queue (ADR-0047 §3), though they are late.
    let QueryResult::Triage(rows) = e.query(&db, Query::Triage).unwrap() else {
        panic!("Triage returns rows");
    };
    for id in &lapsed {
        assert!(rows.iter().all(|r| r.task.id != *id), "{id} is lapsed");
    }
    // Nor do they plan a reminder (#347): the planner reads the open tasks
    // as Today does, even from a window that would still reach them.
    let plan = e
        .reminder_plan(
            &db,
            late() - 6 * DAY_MS as u64,
            late() + DAY_MS as u64,
            &sunrise_domain::ReminderSettings::default(),
        )
        .unwrap();
    for id in &lapsed {
        assert!(
            plan.intents.iter().all(|i| i.entity != *id),
            "{id} is lapsed"
        );
    }
    let QueryResult::StreamTasks(listed) = e.query(&db, Query::StreamTasks(stream_ref(5))).unwrap()
    else {
        panic!("StreamTasks returns tasks");
    };
    let listed: BTreeSet<EntityRef> = listed.into_iter().map(|t| t.id).collect();
    let kept: BTreeSet<EntityRef> = ids
        .iter()
        .copied()
        .filter(|id| !lapsed.contains(id))
        .collect();
    assert_eq!(
        listed, kept,
        "the stream lists every occurrence but the lapsed"
    );
    // Nothing was written: the read derived it, and derives it again.
    assert!(!task(&db, ids[0]).deleted);
}

/// Catch-up writes nothing: every read that applies it leaves the op count
/// where it was, and reading again gives the same answer.
#[test]
fn catch_up_is_derived_and_writes_nothing() {
    for policy in [
        RoutineCatchupPolicy::Skip,
        RoutineCatchupPolicy::Merge,
        RoutineCatchupPolicy::Queue,
    ] {
        let clock = Arc::new(FakeClock(PLMutex::new(T0)));
        let e = engine_seeded(ROOT_331, [6u8; 32], clock.clone());
        let mut db = db_root(ROOT_331);
        let (rid, _) = daily(&e, &mut db, policy.clone());
        set_clock(&clock, late());
        let ops = op_count(&db);
        let rows = tasks_projection(&db);
        let read = |e: &Engine, db: &Db| {
            (
                lapsed(e, db),
                today(e, db),
                titles(e, db, Query::StreamTasks(stream_ref(5))),
                match e.query(db, Query::Triage).unwrap() {
                    QueryResult::Triage(rows) => rows
                        .into_iter()
                        .map(|r| (r.task, r.lateness))
                        .collect::<Vec<_>>(),
                    other => panic!("{other:?}"),
                },
            )
        };
        let first = read(&e, &db);
        assert_eq!(first, read(&e, &db), "{policy:?}: a second read agrees");
        assert_eq!(op_count(&db), ops, "{policy:?}: no read wrote an op");
        assert_eq!(tasks_projection(&db), rows, "{policy:?}: no row moved");
        assert!(stored(&db, rid).rrule.until.is_none());
    }
}

/// A context's list applies catch-up as Today does: a lapsed occurrence of
/// a routine whose template carries the context is not listed.
#[test]
fn catch_up_lapses_occurrences_in_a_context_list() {
    let clock = Arc::new(FakeClock(PLMutex::new(T0)));
    let e = engine_seeded(ROOT_331, [7u8; 32], clock.clone());
    let mut db = db_root(ROOT_331);
    let garden = new_context(&e, &mut db, "garden");
    let mut draft = routine_draft(
        stream_ref(5),
        "FREQ=DAILY",
        NOW + 3_600_000,
        RoutineCatchupPolicy::Skip,
        Vec::new(),
    );
    draft.template.contexts = vec![garden];
    let rid = e
        .apply(&mut db, Command::CreateRoutine(draft))
        .unwrap()
        .entity;
    let all: BTreeSet<EntityRef> = live_series(&db, &[rid]).iter().map(|t| t.id).collect();
    set_clock(&clock, late());
    let lapsed: BTreeSet<EntityRef> = lapsed(&e, &db).into_iter().collect();
    assert_eq!(
        lapsed.len(),
        5,
        "the first five are past their grace window"
    );
    let QueryResult::StreamTasks(listed) = e.query(&db, Query::ContextTasks(garden)).unwrap()
    else {
        panic!("ContextTasks returns tasks");
    };
    let listed: BTreeSet<EntityRef> = listed.into_iter().map(|t| t.id).collect();
    assert_eq!(listed, &all - &lapsed);
}

// ---- refusals ----

/// An edit of one occurrence at a key the series does not produce is
/// refused as not found, and nothing is written.
#[test]
fn an_edit_of_an_occurrence_the_series_lacks_is_not_found() {
    let e = engine();
    let mut db = db();
    let (rid, _) = daily(&e, &mut db, RoutineCatchupPolicy::Skip);
    let r = stored(&db, rid);
    let ops = op_count(&db);
    let err = e
        .apply(
            &mut db,
            Command::UpdateRoutine {
                id: rid,
                scope: RoutineScope::This {
                    key: "2023-11-20T07:00".into(),
                },
                patch: title_patch(&r, "x"),
            },
        )
        .unwrap_err();
    assert!(matches!(err, EngineError::NotFound(_)), "{err:?}");
    assert_eq!(op_count(&db), ops);
}

/// A routine this replica does not hold is not found, under every scope,
/// and nothing is written.
#[test]
fn an_edit_of_an_unknown_routine_is_not_found_under_every_scope() {
    let e = engine();
    let mut db = db();
    let (rid, keys) = daily(&e, &mut db, RoutineCatchupPolicy::Skip);
    let r = stored(&db, rid);
    let unknown = EntityRef::new(EntityKind::Routine, [0x5e; 16]);
    let ops = op_count(&db);
    for scope in [
        RoutineScope::All,
        RoutineScope::This {
            key: keys[1].clone(),
        },
    ] {
        let err = e
            .apply(
                &mut db,
                Command::UpdateRoutine {
                    id: unknown,
                    scope: scope.clone(),
                    patch: title_patch(&r, "x"),
                },
            )
            .unwrap_err();
        assert!(
            matches!(err, EngineError::NotFound(_)),
            "{scope:?}: {err:?}"
        );
    }
    assert_eq!(op_count(&db), ops);
}

/// `merge`: the latest past open occurrence stands for all of them, titled
/// with how many; the others lapse.
#[test]
fn catch_up_merge_shows_the_latest_for_all_of_them() {
    let clock = Arc::new(FakeClock(PLMutex::new(T0)));
    let e = engine_seeded(ROOT_331, [4u8; 32], clock.clone());
    let mut db = db_root(ROOT_331);
    let (rid, keys) = daily(&e, &mut db, RoutineCatchupPolicy::Merge);
    let r = stored(&db, rid);
    let ids: Vec<EntityRef> = keys.iter().map(|k| r.occurrence_task_id(k)).collect();
    set_clock(&clock, late());

    assert_eq!(lapsed(&e, &db), ids[..4].to_vec());
    let now = today(&e, &db);
    assert_eq!(shown(&now, ids[4]), Some("Water plants (x5 catch-up)"));
    assert_eq!(shown(&now, ids[5]), Some("Water plants"));
    for id in &ids[..4] {
        assert_eq!(shown(&now, *id), None);
    }
    // The title is derived at read time; the stored one is the template's.
    assert_eq!(task(&db, ids[4]).title, "Water plants");
}

/// `queue`: every past open occurrence stays, as an ordinary task.
#[test]
fn catch_up_queue_keeps_every_past_open_occurrence() {
    let clock = Arc::new(FakeClock(PLMutex::new(T0)));
    let e = engine_seeded(ROOT_331, [5u8; 32], clock.clone());
    let mut db = db_root(ROOT_331);
    let (rid, keys) = daily(&e, &mut db, RoutineCatchupPolicy::Queue);
    let r = stored(&db, rid);
    set_clock(&clock, late());
    assert!(lapsed(&e, &db).is_empty());
    let now = today(&e, &db);
    for k in &keys[..6] {
        assert_eq!(
            shown(&now, r.occurrence_task_id(k)),
            Some("Water plants"),
            "{k}"
        );
    }
}

// ---- the hard-constraint flag ----

fn window(from: i8, to: (i8, i8)) -> ScheduleConstraint {
    ScheduleConstraint {
        time_of_day: Some(sunrise_domain::TimeOfDayRange::new(
            jiff::civil::time(from, 0, 0, 0),
            jiff::civil::time(to.0, to.1, 0, 0),
        )),
        days_of_week: sunrise_domain::WeekdaySet::new(),
        date_range: None,
        at_place: Vec::new(),
        severity: sunrise_domain::ConstraintSeverity::Hard,
        unknown: Unknowns::new(),
    }
}

/// An occurrence planned outside a `hard` window its routine carries is
/// generated, never dropped, and carries the persisted flag; a re-plan the
/// user makes inside the window clears it, and a constraint edit that the
/// occurrences keep clears it on the untouched ones.
#[test]
fn an_occurrence_breaking_a_hard_constraint_is_generated_and_flagged() {
    let e = engine();
    let mut db = db();
    // The occurrences are at 23:13 UTC; the window is the morning.
    let draft = routine_draft(
        stream_ref(5),
        "FREQ=DAILY",
        NOW + 3_600_000,
        RoutineCatchupPolicy::Skip,
        vec![window(6, (8, 0))],
    );
    let rid = e
        .apply(&mut db, Command::CreateRoutine(draft))
        .unwrap()
        .entity;
    let r = stored(&db, rid);
    let occ = live_series(&db, &[rid]);
    assert_eq!(occ.len(), 14, "every occurrence is generated");
    assert!(occ.iter().all(|t| t.hard_constraint_violated));

    let first = occ[0].id;
    let civil = match &occ[0].planned_at {
        Some(SunriseTime::Zoned { civil, .. }) => *civil,
        other => panic!("{other:?}"),
    };
    let morning = civil.date().at(7, 0, 0, 0);
    e.apply(
        &mut db,
        Command::UpdateTask {
            id: first,
            patch: TaskPatch {
                planned_at: Some(Some(SunriseTime::zoned(morning, "UTC"))),
                ..Default::default()
            },
        },
    )
    .unwrap();
    assert!(!task(&db, first).hard_constraint_violated);

    edit(
        &e,
        &mut db,
        rid,
        RoutineScope::All,
        RoutinePatch {
            scheduling_constraints: Some(vec![window(22, (23, 59))]),
            ..Default::default()
        },
    );
    let untouched = live_series(&db, &[rid])
        .into_iter()
        .filter(|t| t.id != first)
        .collect::<Vec<_>>();
    assert!(!untouched.is_empty());
    assert!(untouched.iter().all(|t| !t.hard_constraint_violated));
    assert_eq!(r.scheduling_constraints, vec![window(6, (8, 0))]);
    e.assert_rebuild_identity(&db);
}

/// An occurrence inside every window is not flagged, and the flag never
/// reaches the wire when false.
#[test]
fn an_occurrence_within_its_constraints_is_not_flagged() {
    let e = engine();
    let mut db = db();
    let draft = routine_draft(
        stream_ref(5),
        "FREQ=DAILY",
        NOW + 3_600_000,
        RoutineCatchupPolicy::Skip,
        vec![window(22, (23, 59))],
    );
    let rid = e
        .apply(&mut db, Command::CreateRoutine(draft))
        .unwrap()
        .entity;
    let occ = live_series(&db, &[rid]);
    assert!(occ.iter().all(|t| !t.hard_constraint_violated));
    let wire = sunrise_cbor::encode_canonical(&occ[0]).unwrap();
    let text = String::from_utf8_lossy(&wire);
    assert!(!text.contains("hard_constraint_violated"));
}
