//! Which occurrences of a routine are live after an edit of it (#1465,
//! `docs/02-domain/routines-and-recurrence.md` §Untouched occurrences): a
//! rule change leaves no gap, a skip, a rule change, a zone change and a
//! deletion take back only what no user and no other entity touched, and
//! what the engine took back it may give again.

use super::*;

fn daily(e: &Engine, db: &mut Db) -> (EntityRef, Vec<EntityRef>) {
    let draft = routine_draft(
        stream_ref(5),
        "FREQ=DAILY",
        NOW + 3_600_000,
        RoutineCatchupPolicy::Skip,
        Vec::new(),
    );
    let rid = e.apply(db, Command::CreateRoutine(draft)).unwrap().entity;
    let r = routine_of(e, db, rid);
    let ids = occurrence_tasks(&r, 14).into_iter().map(|o| o.0).collect();
    (rid, ids)
}

fn edit(e: &Engine, db: &mut Db, id: EntityRef, patch: RoutinePatch) {
    e.apply(
        db,
        Command::UpdateRoutine {
            id,
            scope: sunrise_domain::RoutineScope::All,
            patch,
        },
    )
    .unwrap();
}

fn rule(text: &str) -> RoutinePatch {
    RoutinePatch {
        rrule: Some(RRule::parse(text).unwrap()),
        ..Default::default()
    }
}

fn live(e: &Engine, db: &Db, id: EntityRef) -> bool {
    !task_of(e, db, id).deleted
}

/// Touch each of the first five of `ids` a different way: a new title, a
/// note, an attachment, a block and a focus session. The last three write
/// nothing on the task itself.
fn touch(e: &Engine, db: &mut Db, ids: &[EntityRef]) {
    for (id, patch) in [
        (
            ids[0],
            TaskPatch {
                title: Some("Mine".into()),
                ..Default::default()
            },
        ),
        (
            ids[1],
            TaskPatch {
                body: Some(Some(NoteBody(b"the big pot".to_vec()))),
                ..Default::default()
            },
        ),
    ] {
        e.apply(db, Command::UpdateTask { id, patch }).unwrap();
    }
    e.apply(db, Command::AttachFile(attachment_draft(ids[2])))
        .unwrap();
    let block = e
        .apply(db, Command::CreateBlock(block_draft(9, 1, Some("Garden"))))
        .unwrap()
        .entity;
    e.apply(
        db,
        Command::BindTask {
            block,
            task: ids[3],
            occurrence: None,
        },
    )
    .unwrap();
    open_session(e, db, ids[4]);
}

/// The generation marker only bounds catch-up: a rule change expands the
/// whole horizon again, and an occurrence the engine took back comes back
/// with the rule that has it.
#[test]
fn a_rule_change_leaves_no_gap() {
    let clock = Arc::new(FakeClock(PLMutex::new(NOW as u64)));
    let e = engine_clocked(clock.clone());
    let mut db = db();
    let (rid, ids) = daily(&e, &mut db);
    edit(&e, &mut db, rid, rule("FREQ=WEEKLY"));
    assert!(live(&e, &db, ids[0]) && live(&e, &db, ids[7]));
    assert!(!live(&e, &db, ids[1]), "off the weekly rule");

    edit(&e, &mut db, rid, rule("FREQ=DAILY"));
    for (i, id) in ids.iter().enumerate() {
        assert!(live(&e, &db, *id), "day {i} is empty after the change back");
    }
    e.assert_rebuild_identity(&db);
}

/// A rule with a longer horizon has materialized further ahead than the new
/// one looks: the occurrences both rules have stay.
#[test]
fn a_shorter_horizon_keeps_the_occurrences_both_rules_have() {
    let e = engine();
    let mut db = db();
    let (rid, _) = daily(&e, &mut db);
    edit(&e, &mut db, rid, rule("FREQ=WEEKLY"));
    let r = routine_of(&e, &db, rid);
    let far = r
        .occurrences_in(
            (ms_to_ts(NOW + 20 * DAY_MS), ms_to_ts(NOW + 40 * DAY_MS)),
            &jiff::tz::TimeZone::UTC,
        )
        .unwrap();
    assert!(!far.is_empty());
    edit(&e, &mut db, rid, rule("FREQ=DAILY"));
    for o in &far {
        assert!(live(&e, &db, r.occurrence_task_id(&o.key)), "{:?}", o.key);
    }
}

/// A rule change keeps every occurrence a user edited or something refers
/// to.
#[test]
fn a_rule_change_keeps_touched_occurrences() {
    let e = engine();
    let mut db = db();
    let (rid, ids) = daily(&e, &mut db);
    touch(&e, &mut db, &ids[1..6]);
    edit(&e, &mut db, rid, rule("FREQ=WEEKLY"));
    for id in &ids[1..6] {
        assert!(live(&e, &db, *id), "{}", task_of(&e, &db, *id).title);
    }
    assert!(!live(&e, &db, ids[6]), "an untouched one is taken back");
}

/// A skip keeps the task of an occurrence a user edited or something refers
/// to, and takes back an untouched one.
#[test]
fn a_skip_keeps_touched_occurrences() {
    let e = engine();
    let mut db = db();
    let (rid, ids) = daily(&e, &mut db);
    touch(&e, &mut db, &ids);
    let r = routine_of(&e, &db, rid);
    let keys: Vec<_> = r
        .occurrences_in(
            (ms_to_ts(NOW), ms_to_ts(NOW + 14 * DAY_MS)),
            &jiff::tz::TimeZone::UTC,
        )
        .unwrap()
        .into_iter()
        .map(|o| o.key)
        .collect();
    for key in &keys[..6] {
        e.apply(
            &mut db,
            Command::SkipRoutineOccurrence {
                id: rid,
                occurrence_key: key.clone(),
            },
        )
        .unwrap();
    }
    for id in &ids[..5] {
        assert!(live(&e, &db, *id), "{}", task_of(&e, &db, *id).title);
    }
    assert!(!live(&e, &db, ids[5]), "an untouched one is taken back");
}

/// A zone change moves the plan of the untouched future occurrences only.
#[test]
fn a_zone_change_leaves_touched_occurrences_as_they_are() {
    let e = engine();
    let mut db = db();
    let (rid, ids) = daily(&e, &mut db);
    touch(&e, &mut db, &ids);
    let before: Vec<_> = ids.iter().map(|id| task_of(&e, &db, *id)).collect();
    edit(
        &e,
        &mut db,
        rid,
        RoutinePatch {
            timezone: Some("Europe/Berlin".into()),
            ..Default::default()
        },
    );
    for (i, was) in before.iter().enumerate() {
        let now = task_of(&e, &db, was.id);
        let Some(SunriseTime::Zoned { tz, .. }) = &now.planned_at else {
            panic!("{:?}", now.planned_at);
        };
        if i < 5 {
            assert_eq!(tz, "UTC", "occurrence {i} was moved");
        } else {
            assert_eq!(tz, "Europe/Berlin", "occurrence {i}");
        }
    }
}

/// Deleting or archiving a routine takes back its untouched future
/// occurrences and leaves the touched, the past and the closed ones;
/// restoring it gives them again.
#[test]
fn a_routine_that_stops_takes_its_untouched_future_with_it() {
    for archive in [false, true] {
        let clock = Arc::new(FakeClock(PLMutex::new(NOW as u64)));
        let e = engine_clocked(clock.clone());
        let mut db = db();
        let (rid, ids) = daily(&e, &mut db);
        touch(&e, &mut db, &ids[2..7]);
        e.apply(&mut db, Command::CompleteTask(ids[7])).unwrap();
        set_clock(&clock, (NOW + DAY_MS + 2 * 3_600_000) as u64);
        if archive {
            let patch = RoutinePatch {
                archived: Some(true),
                ..Default::default()
            };
            edit(&e, &mut db, rid, patch);
        } else {
            e.apply(&mut db, Command::DeleteRoutine(rid)).unwrap();
        }
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(live(&e, &db, *id), i < 8, "occurrence {i}, {archive}");
        }
        if archive {
            let patch = RoutinePatch {
                archived: Some(false),
                ..Default::default()
            };
            edit(&e, &mut db, rid, patch);
        } else {
            e.apply(&mut db, Command::Restore(rid)).unwrap();
        }
        for (i, id) in ids.iter().enumerate() {
            assert!(live(&e, &db, *id), "occurrence {i} back, {archive}");
        }
        e.assert_rebuild_identity(&db);
    }
}

/// A tombstone the user made is never undone by generation.
#[test]
fn an_occurrence_the_user_deleted_stays_deleted() {
    let e = engine();
    let mut db = db();
    let (rid, ids) = daily(&e, &mut db);
    e.apply(&mut db, Command::DeleteTask(ids[1])).unwrap();
    edit(&e, &mut db, rid, rule("FREQ=WEEKLY"));
    edit(&e, &mut db, rid, rule("FREQ=DAILY"));
    e.apply(&mut db, Command::MaterializeRoutines { now_ms: NOW as u64 })
        .unwrap();
    assert!(!live(&e, &db, ids[1]));
    assert!(live(&e, &db, ids[2]));
}
