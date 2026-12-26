//! Occurrences across a merge (#1465): what a person did to one wins over the
//! engine taking it back, whichever device did either and in whatever order
//! the two arrive; the open occurrences ahead are the merged routine's; and
//! what was missed is read off the merged routine, not off this device.

use super::field_merge::{emit_patch, patch, set};
use super::*;
use ciborium::value::Value;
use sunrise_domain::rrule::CompletionUnit;
use sunrise_domain::{CivilOffset, OccurrenceKey, RoutineScope};

pub(super) const HOUR_MS: i64 = 3_600_000;

/// Two devices holding one daily routine, an hour from now in UTC, and its
/// first occurrences.
pub(super) fn daily_pair(
    edit: impl FnOnce(&mut RoutineDraft),
) -> (Pair, EntityRef, Vec<EntityRef>) {
    let mut p = synced_pair(ROOT, true);
    at(&p, NOW);
    let mut d = routine_draft(
        stream_ref(5),
        "FREQ=DAILY",
        NOW + HOUR_MS,
        RoutineCatchupPolicy::Skip,
        Vec::new(),
    );
    edit(&mut d);
    // Checking after every write is most of these tests' time; they check
    // once the devices have settled.
    crate::engine::rebuild::check::disable();
    let done = p.ea.apply(&mut p.dba, Command::CreateRoutine(d)).unwrap();
    let rid = done.entity;
    sync(&mut p);
    let routine = routine_of(&p.ea, &p.dba, rid);
    let ids = occurrence_tasks(&routine, 14)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    (p, rid, ids)
}

pub(super) fn at(p: &Pair, now: i64) {
    set_clock(&p.ca, now.cast_unsigned());
    set_clock(&p.cb, now.cast_unsigned());
}

pub(super) fn generate(e: &Engine, db: &mut Db) {
    let now_ms = e.clock.now_ms();
    e.apply(db, Command::MaterializeRoutines { now_ms })
        .unwrap();
}

/// Sync, generate on both and sync again: what two connected devices do.
pub(super) fn settle(p: &mut Pair) {
    for _ in 0..2 {
        sync(p);
        generate(&p.ea, &mut p.dba);
        generate(&p.eb, &mut p.dbb);
    }
    sync(p);
}

/// The two devices hold the same live tasks, each what a rebuild folds, and
/// generating again writes nothing.
#[track_caller]
pub(super) fn assert_settled(p: &mut Pair) {
    for (e, db) in [(&p.ea, &mut p.dba), (&p.eb, &mut p.dbb)] {
        let ops = op_count(db);
        generate(e, db);
        assert_eq!(op_count(db), ops, "generation is not at rest");
        e.assert_rebuild_identity(db);
    }
    assert_eq!(live_task_ids(&p.dba), live_task_ids(&p.dbb));
}

pub(super) fn edit(e: &Engine, db: &mut Db, id: EntityRef, patch: RoutinePatch) {
    let scope = RoutineScope::All;
    e.apply(db, Command::UpdateRoutine { id, scope, patch })
        .unwrap();
}

pub(super) fn rule(r: &str) -> RoutinePatch {
    RoutinePatch {
        rrule: Some(RRule::parse(r).unwrap()),
        ..Default::default()
    }
}

pub(super) fn after_completion(n: u32) -> RoutinePatch {
    RoutinePatch {
        rrule: Some(RRule::after_completion(n, CompletionUnit::Day)),
        ..Default::default()
    }
}

pub(super) fn archived(on: bool) -> RoutinePatch {
    RoutinePatch {
        archived: Some(on),
        ..Default::default()
    }
}

pub(super) fn paused(on: bool) -> RoutinePatch {
    RoutinePatch {
        paused: Some(on),
        ..Default::default()
    }
}

pub(super) fn live(e: &Engine, db: &Db, id: EntityRef) -> bool {
    !task_of(e, db, id).deleted
}

/// The routine's open occurrences on this device.
fn open(e: &Engine, db: &Db, rid: EntityRef) -> Vec<Task> {
    live_task_ids(db)
        .into_iter()
        .map(|id| task_of(e, db, EntityRef::new(EntityKind::Task, id)))
        .filter(|t| t.routine_id == Some(rid) && t.is_open())
        .collect()
}

fn due(t: &Task) -> jiff::Timestamp {
    t.routine_occurrence.unwrap()
}

/// The key of the daily occurrence `id` near day `day`.
pub(super) fn key_of(
    e: &Engine,
    db: &Db,
    rid: EntityRef,
    id: EntityRef,
    day: i64,
) -> OccurrenceKey {
    routine_of(e, db, rid)
        .occurrence_key_of(&id, ms_to_ts(NOW + day * DAY_MS))
        .unwrap()
}

/// Each thing a person can do to an occurrence.
const TOUCHES: [&str; 7] = [
    "retitle",
    "note",
    "complete",
    "attach",
    "block",
    "focus",
    "dependency",
];

pub(super) fn touch(e: &Engine, db: &mut Db, how: &str, id: EntityRef) {
    let update = |id, patch| Command::UpdateTask { id, patch };
    let command = match how {
        "retitle" => update(
            id,
            TaskPatch {
                title: Some("Mine".into()),
                ..Default::default()
            },
        ),
        "note" => update(
            id,
            TaskPatch {
                body: Some(Some(NoteBody(b"the big pot".to_vec()))),
                ..Default::default()
            },
        ),
        "complete" => Command::CompleteTask(id),
        "attach" => Command::AttachFile(attachment_draft(id)),
        "block" => {
            let mut draft = block_draft(9, 1, Some("Garden"));
            draft.tasks = vec![id];
            Command::CreateBlock(draft)
        }
        "focus" => {
            open_session(e, db, id);
            return;
        }
        _ => {
            let draft = TaskDraft {
                title: "Repot".into(),
                ..Default::default()
            };
            let waits = e.apply(db, Command::CreateTask(draft)).unwrap().entity;
            update(
                waits,
                TaskPatch {
                    blocked_by: Some(vec![id]),
                    ..Default::default()
                },
            )
        }
    };
    e.apply(db, command).unwrap();
}

/// Make the first device take occurrence 1 back, by `end`.
fn take_back(p: &mut Pair, end: &str, rid: EntityRef, ids: &[EntityRef]) {
    match end {
        "skip" => {
            let occurrence_key = key_of(&p.ea, &p.dba, rid, ids[1], 1);
            let skip = Command::SkipRoutineOccurrence {
                id: rid,
                occurrence_key,
            };
            p.ea.apply(&mut p.dba, skip).unwrap();
        }
        "rule" => edit(&p.ea, &mut p.dba, rid, rule("FREQ=WEEKLY")),
        "archive" => edit(&p.ea, &mut p.dba, rid, archived(true)),
        "kind" => edit(&p.ea, &mut p.dba, rid, after_completion(3)),
        _ => {
            p.ea.apply(&mut p.dba, Command::DeleteRoutine(rid)).unwrap();
        }
    }
    assert!(!live(&p.ea, &p.dba, ids[1]), "{end}");
}

/// One device takes an occurrence back while the other, not having heard,
/// works on it. The work wins on both, whichever clock is ahead, no further
/// write is needed for it, and nobody is asked to settle a conflict.
#[test]
fn what_a_person_did_wins_over_a_concurrent_take_back() {
    for how in TOUCHES {
        for (taker_ms, person_ms) in [(240_000, 1), (1, 240_000)] {
            for end in ["skip", "rule", "archive", "delete", "kind"] {
                let (mut p, rid, ids) = daily_pair(|_| {});
                set_clock(&p.ca, (NOW + taker_ms).cast_unsigned());
                set_clock(&p.cb, (NOW + person_ms).cast_unsigned());
                take_back(&mut p, end, rid, &ids);
                touch(&p.eb, &mut p.dbb, how, ids[1]);
                sync(&mut p);
                let why = format!("{how} against {end}, taken back at {taker_ms}");
                assert!(live(&p.ea, &p.dba, ids[1]), "lost where taken back: {why}");
                assert!(live(&p.eb, &p.dbb, ids[1]), "lost where touched: {why}");
                assert_eq!(live_task_ids(&p.dba), live_task_ids(&p.dbb), "{why}");
                let asked = Query::Conflicts {
                    entity: Some(ids[1]),
                    include_quiet: false,
                };
                assert!(
                    matches!(p.ea.query(&p.dba, asked).unwrap(), QueryResult::Conflicts(c) if c.is_empty()),
                    "nobody deleted it: {why}"
                );
                at(&p, NOW + HOUR_MS / 2);
                settle(&mut p);
                assert!(live(&p.ea, &p.dba, ids[1]), "{why}");
                assert_settled(&mut p);
            }
        }
    }
}

/// A deletion by a person is a deletion, whatever another device did
/// meanwhile, and the engine does not give the occurrence back.
#[test]
fn what_a_person_deleted_stays_deleted() {
    let (mut p, rid, ids) = daily_pair(|_| {});
    edit(&p.ea, &mut p.dba, rid, rule("FREQ=WEEKLY"));
    touch(&p.eb, &mut p.dbb, "retitle", ids[1]);
    p.eb.apply(&mut p.dbb, Command::DeleteTask(ids[1])).unwrap();
    sync(&mut p);
    assert!(!live(&p.ea, &p.dba, ids[1]));
    edit(&p.ea, &mut p.dba, rid, rule("FREQ=DAILY"));
    settle(&mut p);
    assert!(!live(&p.ea, &p.dba, ids[1]));
    assert!(live(&p.ea, &p.dba, ids[2]));
    assert_settled(&mut p);
}

/// Another device that trusts both and holds nothing.
pub(super) fn third(p: &Pair) -> (Engine, Db) {
    let c = engine_seeded(ROOT, [3u8; 32], p.ca.clone());
    let mut dbc = db_root(ROOT);
    trust(&c, &mut dbc, &p.ea);
    trust(&c, &mut dbc, &p.eb);
    (c, dbc)
}

/// The merged state decides, so a replica that hears it all backwards shows
/// what the others do.
#[test]
fn a_touched_occurrence_stands_whatever_order_the_ops_arrive_in() {
    for how in TOUCHES {
        let (mut p, rid, ids) = daily_pair(|_| {});
        take_back(&mut p, "rule", rid, &ids);
        touch(&p.eb, &mut p.dbb, how, ids[1]);
        sync(&mut p);
        let (c, mut dbc) = third(&p);
        for env in all_envs(&p.dba).into_iter().rev() {
            c.apply_remote_all(&mut dbc, &env).unwrap();
        }
        assert!(live(&c, &dbc, ids[1]), "{how}");
        assert_eq!(live_task_ids(&dbc), live_task_ids(&p.dba), "{how}");
        c.assert_rebuild_identity(&dbc);
    }
}

/// Take away what refers to an occurrence the routine no longer has, and
/// nothing holds it: it is gone again, as if it had never been touched.
#[test]
fn an_occurrence_nothing_refers_to_any_more_is_gone_again() {
    let (mut p, rid, ids) = daily_pair(|_| {});
    take_back(&mut p, "rule", rid, &ids);
    let mut draft = block_draft(9, 1, None);
    draft.tasks = vec![ids[1]];
    let block = p.eb.apply(&mut p.dbb, Command::CreateBlock(draft)).unwrap();
    sync(&mut p);
    assert!(live(&p.ea, &p.dba, ids[1]));
    let delete = Command::DeleteBlock {
        id: block.entity,
        scope: sunrise_domain::EditScope::All,
    };
    p.ea.apply(&mut p.dba, delete).unwrap();
    sync(&mut p);
    assert!(!live(&p.ea, &p.dba, ids[1]) && !live(&p.eb, &p.dbb, ids[1]));
    assert_settled(&mut p);
}

/// A device that kept generating from the routine another had changed leaves
/// nothing behind once the two have synced.
#[test]
fn what_a_stale_device_generated_is_taken_back() {
    for end in ["rule", "archive", "delete", "kind"] {
        let (mut p, rid, ids) = daily_pair(|_| {});
        take_back(&mut p, end, rid, &ids);
        let kept = open(&p.ea, &p.dba, rid).len();
        // A week later the other opens, before it has synced.
        at(&p, NOW + 7 * DAY_MS);
        generate(&p.eb, &mut p.dbb);
        assert!(open(&p.eb, &p.dbb, rid).len() > 20);
        settle(&mut p);
        let routine = routine_of(&p.ea, &p.dba, rid);
        for t in open(&p.ea, &p.dba, rid) {
            let has = routine
                .occurrence_key_of(&t.id, due(&t))
                .is_some_and(|k| routine.has_occurrence(&k))
                || (end == "kind" && !routine.places(&[t.id]).is_empty());
            assert!(has, "{end}: {} is no occurrence of it", due(&t));
        }
        assert!(open(&p.ea, &p.dba, rid).len() <= kept + 1, "{end}");
        assert_settled(&mut p);
    }
}

/// What an older build left behind when a rule changed is cleaned up by the
/// first generation.
#[test]
fn what_an_older_build_left_behind_is_taken_back() {
    let (mut p, rid, ids) = daily_pair(|_| {});
    // The routine's op alone, as that build wrote it.
    let weekly = Value::serialized(&RRule::parse("FREQ=WEEKLY").unwrap()).unwrap();
    let op = patch(rid, false, vec![("rrule", set(weekly))]);
    emit_patch(&p.eb, &mut p.dbb, &META_STREAM, &op);
    sync(&mut p);
    assert!(live(&p.ea, &p.dba, ids[1]));
    settle(&mut p);
    assert!(!live(&p.ea, &p.dba, ids[1]));
    assert!(live(&p.ea, &p.dba, ids[7]));
    assert_settled(&mut p);
}

/// Two rules set at once leave the occurrences of the one that won.
#[test]
fn two_rule_changes_at_once_leave_one_rules_occurrences() {
    let (mut p, rid, _) = daily_pair(|_| {});
    set_clock(&p.cb, (NOW + 1_000).cast_unsigned());
    edit(&p.ea, &mut p.dba, rid, rule("FREQ=WEEKLY;BYDAY=MO"));
    edit(&p.eb, &mut p.dbb, rid, rule("FREQ=WEEKLY;BYDAY=TH"));
    settle(&mut p);
    let days: Vec<_> = open(&p.ea, &p.dba, rid)
        .iter()
        .map(|t| due(t).to_zoned(jiff::tz::TimeZone::UTC).weekday())
        .collect();
    assert!(!days.is_empty());
    assert!(days.iter().all(|d| *d == jiff::civil::Weekday::Thursday));
    assert_settled(&mut p);
}

/// A skip reaches an occurrence only the other device had generated.
#[test]
fn a_skip_takes_back_what_only_another_device_had() {
    let (mut p, rid, _) = daily_pair(|_| {});
    let last = NOW + HOUR_MS + 14 * DAY_MS;
    let occurrence_key = OccurrenceKey::from(
        ms_to_ts(last)
            .to_zoned(jiff::tz::TimeZone::UTC)
            .strftime("%Y-%m-%dT%H:%M")
            .to_string(),
    );
    let skip = Command::SkipRoutineOccurrence {
        id: rid,
        occurrence_key: occurrence_key.clone(),
    };
    p.ea.apply(&mut p.dba, skip).unwrap();
    set_clock(&p.cb, (NOW + 3 * DAY_MS).cast_unsigned());
    generate(&p.eb, &mut p.dbb);
    let id = routine_of(&p.eb, &p.dbb, rid).occurrence_task_id(&occurrence_key);
    assert!(live(&p.eb, &p.dbb, id));
    at(&p, NOW + 3 * DAY_MS);
    settle(&mut p);
    assert!(!live(&p.eb, &p.dbb, id));
    assert_settled(&mut p);
}

/// What a stale device generated from the routine's old zone and title reads
/// as the merged routine has it.
#[test]
fn what_a_stale_device_generated_takes_the_merged_zone_and_template() {
    let (mut p, rid, _) = daily_pair(|d| {
        d.starts_at = SunriseTime::zoned(jiff::civil::date(2023, 11, 15).at(9, 0, 0, 0), "UTC");
    });
    let mut template = routine_of(&p.ea, &p.dba, rid).routine.template;
    template.title = "Feed plants".into();
    let change = RoutinePatch {
        template: Some(template),
        timezone: Some("Asia/Tokyo".into()),
        ..Default::default()
    };
    edit(&p.ea, &mut p.dba, rid, change);
    at(&p, NOW + 5 * DAY_MS);
    generate(&p.eb, &mut p.dbb);
    settle(&mut p);
    let mut ahead = open(&p.ea, &p.dba, rid);
    ahead.retain(|t| due(t) > ms_to_ts(NOW + 6 * DAY_MS));
    assert!(ahead.len() > 10);
    for t in ahead {
        assert_eq!(t.title, "Feed plants");
        let Some(SunriseTime::Zoned { tz, .. }) = &t.planned_at else {
            panic!("{:?}", t.planned_at)
        };
        assert_eq!(tz, "Asia/Tokyo");
    }
    assert_settled(&mut p);
}

/// A newly paired device, which has never generated.
fn paired_later(p: &Pair) -> (Engine, Db) {
    let (c, mut dbc) = third(p);
    for env in all_envs(&p.dba) {
        c.apply_remote_all(&mut dbc, &env).unwrap();
    }
    (c, dbc)
}

/// A device paired later invents nothing the others never held: not what came
/// due while the routine was paused or archived, not a date from before the
/// rule or the deadline it has now.
#[test]
fn a_device_paired_later_invents_no_missed_occurrence() {
    for case in ["paused", "archived", "rule", "deadline", "still paused"] {
        let (mut p, rid, _) = daily_pair(|d| {
            if case == "rule" {
                d.rrule = RRule::parse("FREQ=YEARLY").unwrap();
            }
            if case != "deadline" {
                d.template.hard_due_offset = CivilOffset::parse("1");
            }
        });
        let (e, db) = (&p.ea, &mut p.dba);
        let later = || set_clock(&p.ca, (NOW + 40 * DAY_MS).cast_unsigned());
        match case {
            "paused" => {
                edit(e, db, rid, paused(true));
                later();
                edit(e, db, rid, paused(false));
            }
            "still paused" => {
                edit(e, db, rid, paused(true));
                later();
            }
            "archived" => {
                edit(e, db, rid, archived(true));
                later();
                edit(e, db, rid, archived(false));
            }
            "rule" => {
                later();
                edit(e, db, rid, rule("FREQ=DAILY"));
            }
            _ => {
                later();
                generate(e, db);
                let mut t = routine_of(e, db, rid).routine.template;
                t.hard_due_offset = CivilOffset::parse("1");
                let change = RoutinePatch {
                    template: Some(t),
                    ..Default::default()
                };
                edit(e, db, rid, change);
            }
        }
        let held = live_task_ids(&p.dba);
        let (c, mut dbc) = paired_later(&p);
        generate(&c, &mut dbc);
        assert_eq!(live_task_ids(&dbc), held, "{case}");
        // The days before the deadline, and the ones in a pause, are not late.
        if !matches!(case, "still paused" | "rule") {
            let before = ms_to_ts(NOW + 39 * DAY_MS);
            for t in open(&c, &dbc, rid) {
                assert!(
                    due(&t) > before || t.hard_due_at.is_none(),
                    "{case}: {}",
                    due(&t)
                );
            }
        }
    }
}

/// What neither device was there to generate, and came due since the routine
/// was last changed, was missed: both say so, and so does one paired since.
#[test]
fn an_occurrence_missed_since_the_last_change_is_late_on_every_device() {
    let (mut p, rid, _) = daily_pair(|d| {
        d.template.hard_due_offset = CivilOffset::parse("1");
    });
    at(&p, NOW + 20 * DAY_MS);
    let (c, mut dbc) = paired_later(&p);
    generate(&c, &mut dbc);
    generate(&p.ea, &mut p.dba);
    assert_eq!(live_task_ids(&dbc), live_task_ids(&p.dba));
    assert!(open(&p.ea, &p.dba, rid).len() > 30);
    settle(&mut p);
    assert_settled(&mut p);
}

/// A backlog under `merge` is one catch-up, whichever devices make it.
#[test]
fn a_merged_backlog_is_one_catch_up_on_every_device() {
    let (mut p, rid, ids) = daily_pair(|d| d.catchup_policy = RoutineCatchupPolicy::Merge);
    at(&p, NOW + 30 * DAY_MS);
    generate(&p.ea, &mut p.dba);
    let held = live_task_ids(&p.dba);
    let mut past = open(&p.ea, &p.dba, rid);
    past.retain(|t| due(t) <= ms_to_ts(NOW + 30 * DAY_MS) && !ids.contains(&t.id));
    assert_eq!(past.len(), 1);
    sync(&mut p);
    generate(&p.eb, &mut p.dbb);
    let (c, mut dbc) = paired_later(&p);
    generate(&c, &mut dbc);
    assert_eq!(live_task_ids(&p.dbb), held);
    assert_eq!(live_task_ids(&dbc), held);
}

/// A device that opens with a deadline another has since archived or paused
/// makes late tasks it cannot know are none; the merge takes them back.
#[test]
fn what_a_stale_device_called_late_is_taken_back() {
    for change in [archived(true), paused(true)] {
        for resumed in [false, true] {
            let (mut p, rid, _) = daily_pair(|d| {
                d.template.hard_due_offset = CivilOffset::parse("1");
            });
            edit(&p.ea, &mut p.dba, rid, change.clone());
            at(&p, NOW + 40 * DAY_MS);
            if resumed {
                let undo = RoutinePatch {
                    archived: change.archived.map(|_| false),
                    paused: change.paused.map(|_| false),
                    ..Default::default()
                };
                edit(&p.ea, &mut p.dba, rid, undo);
            }
            let held = live_task_ids(&p.dba);
            at(&p, NOW + 40 * DAY_MS + 1);
            generate(&p.eb, &mut p.dbb);
            assert!(open(&p.eb, &p.dbb, rid).len() > 40);
            settle(&mut p);
            assert_eq!(live_task_ids(&p.dba), held, "{change:?}, {resumed}");
            assert_settled(&mut p);
        }
    }
}

/// An occurrence that came due while the routine was paused is not late, on
/// any device, while the pause lasts or after it.
#[test]
fn an_occurrence_due_in_a_pause_is_not_late() {
    let (mut p, rid, ids) = daily_pair(|d| {
        d.template.hard_due_offset = CivilOffset::parse("1");
    });
    at(&p, NOW + DAY_MS + 2 * HOUR_MS);
    edit(&p.ea, &mut p.dba, rid, paused(true));
    settle(&mut p);
    at(&p, NOW + 6 * DAY_MS);
    let today = |e: &Engine, db: &Db| -> BTreeSet<EntityRef> {
        let q = Query::TodayView {
            now_ms: (NOW + 6 * DAY_MS).cast_unsigned(),
            contexts: Vec::new(),
        };
        match e.query(db, q).unwrap() {
            QueryResult::TodayView(rows) => rows.into_iter().map(|r| r.task.id).collect(),
            other => panic!("{other:?}"),
        }
    };
    let late = BTreeSet::from([ids[0], ids[1]]);
    let mut shown = today(&p.eb, &p.dbb);
    // Yesterday's is in its grace window, and today's is still ahead.
    shown.remove(&ids[5]);
    shown.remove(&ids[6]);
    assert_eq!(shown, late, "missed before the pause");
    edit(&p.eb, &mut p.dbb, rid, paused(false));
    settle(&mut p);
    for (e, db) in [(&p.ea, &p.dba), (&p.eb, &p.dbb)] {
        let shown = today(e, db);
        assert!(shown.is_superset(&late));
        for (day, id) in ids[2..6].iter().enumerate() {
            assert!(!shown.contains(id), "day {day} of the pause is late");
        }
    }
    assert_settled(&mut p);
}

/// A deadline set now is no deadline an occurrence already past had.
#[test]
fn a_new_deadline_makes_nothing_late() {
    let (mut p, rid, ids) = daily_pair(|_| {});
    at(&p, NOW + 5 * DAY_MS);
    let mut t = routine_of(&p.ea, &p.dba, rid).routine.template;
    t.hard_due_offset = CivilOffset::parse("1");
    let change = RoutinePatch {
        template: Some(t),
        ..Default::default()
    };
    edit(&p.ea, &mut p.dba, rid, change);
    settle(&mut p);
    for (day, id) in ids.iter().enumerate() {
        let has = task_of(&p.eb, &p.dbb, *id).hard_due_at.is_some();
        assert_eq!(has, day >= 5, "day {day}");
    }
    assert_settled(&mut p);
}

/// A skip an older build made tombstoned the task as a user would. An un-skip
/// brings it back all the same, whichever device takes the skip back.
#[test]
fn an_unskip_brings_back_what_an_older_build_skipped() {
    for days in [0, 3] {
        let (mut p, rid, ids) = daily_pair(|_| {});
        let occurrence_key = key_of(&p.ea, &p.dba, rid, ids[1], 1);
        // core-v0.2.0's skip: a user's deletion of the task, and the key.
        p.ea.apply(&mut p.dba, Command::DeleteTask(ids[1])).unwrap();
        let skip = Command::SkipRoutineOccurrence {
            id: rid,
            occurrence_key: occurrence_key.clone(),
        };
        p.ea.apply(&mut p.dba, skip).unwrap();
        sync(&mut p);
        at(&p, NOW + days * DAY_MS);
        let unskip = Command::UnskipRoutineOccurrence {
            id: rid,
            occurrence_key,
        };
        p.eb.apply(&mut p.dbb, unskip).unwrap();
        assert!(live(&p.eb, &p.dbb, ids[1]), "after {days} days");
        settle(&mut p);
        assert!(live(&p.ea, &p.dba, ids[1]));
        assert_settled(&mut p);
    }
}

/// An occurrence brought back by name after its time is the user's: a device
/// that had not heard does not take it back.
#[test]
fn an_unskip_of_a_past_occurrence_stands_against_a_stale_device() {
    let (mut p, rid, ids) = daily_pair(|_| {});
    let occurrence_key = key_of(&p.ea, &p.dba, rid, ids[1], 1);
    let skip = Command::SkipRoutineOccurrence {
        id: rid,
        occurrence_key: occurrence_key.clone(),
    };
    p.ea.apply(&mut p.dba, skip).unwrap();
    // The rule changed since, so nothing says by itself it was missed.
    at(&p, NOW + 3 * DAY_MS);
    edit(
        &p.ea,
        &mut p.dba,
        rid,
        rule("FREQ=DAILY;INTERVAL=1;WKST=SU"),
    );
    at(&p, NOW + 3 * DAY_MS + 1);
    let unskip = Command::UnskipRoutineOccurrence {
        id: rid,
        occurrence_key,
    };
    p.ea.apply(&mut p.dba, unskip).unwrap();
    settle(&mut p);
    assert!(live(&p.ea, &p.dba, ids[1]));
    assert_settled(&mut p);
}

/// Between a calendar rule and one that repeats after completion, and back,
/// the day has one open occurrence, whatever the time of the change.
#[test]
fn a_change_of_kind_leaves_one_open_occurrence_for_the_day() {
    let utc = jiff::tz::TimeZone::UTC;
    let day = ms_to_ts(NOW + HOUR_MS).to_zoned(utc.clone()).date();
    for minutes in [-30, 30] {
        for from_completion in [false, true] {
            for touched in [false, true] {
                let (mut p, rid, _) = daily_pair(|d| {
                    if from_completion {
                        d.rrule = RRule::after_completion(3, CompletionUnit::Day);
                    }
                });
                let today = |p: &Pair| -> Vec<EntityRef> {
                    open(&p.ea, &p.dba, rid)
                        .iter()
                        .filter(|t| due(t).to_zoned(utc.clone()).date() == day)
                        .map(|t| t.id)
                        .collect()
                };
                let why = format!("{minutes} min, {from_completion}, {touched}");
                let first = today(&p);
                assert_eq!(first.len(), 1, "{why}");
                if touched {
                    touch(&p.ea, &mut p.dba, "retitle", first[0]);
                }
                at(&p, NOW + HOUR_MS + minutes * 60_000);
                let was = routine_of(&p.ea, &p.dba, rid).routine;
                let to = if from_completion {
                    rule("FREQ=DAILY")
                } else {
                    after_completion(3)
                };
                edit(&p.ea, &mut p.dba, rid, to);
                // One of the calendar's own still ahead today is made beside
                // a touched one of the series before.
                let beside = usize::from(touched && from_completion && minutes < 0);
                assert_eq!(today(&p).len(), 1 + beside, "{why}");
                settle(&mut p);
                assert_eq!(today(&p).len(), 1 + beside, "settled, {why}");
                let undo = RoutinePatch {
                    rrule: Some(was.rrule),
                    starts_at: Some(was.starts_at),
                    ..Default::default()
                };
                edit(&p.ea, &mut p.dba, rid, undo);
                assert_eq!(today(&p), first, "undone, {why}");
                settle(&mut p);
                assert_eq!(today(&p), first, "undone and settled, {why}");
                assert_settled(&mut p);
            }
        }
    }
}

/// One device ends a routine while another moves its start past that. The
/// two together refuse nothing but another end or start as wrong: the routine
/// can be paused, archived, renamed and re-ruled, and its end set right.
#[test]
fn a_routine_merged_to_an_end_before_its_start_can_still_be_edited() {
    let (mut p, rid, _) = daily_pair(|_| {});
    let day = |n: i64| {
        let at = ms_to_ts(NOW + HOUR_MS + n * DAY_MS).to_zoned(jiff::tz::TimeZone::UTC);
        at.datetime()
    };
    let end = RoutinePatch {
        ends_at: Some(Some(SunriseTime::all_day(day(5).date()))),
        ..Default::default()
    };
    edit(&p.ea, &mut p.dba, rid, end);
    let start = RoutinePatch {
        starts_at: Some(SunriseTime::floating(day(9))),
        ..Default::default()
    };
    edit(&p.eb, &mut p.dbb, rid, start);
    settle(&mut p);
    let mut template = routine_of(&p.ea, &p.dba, rid).routine.template;
    template.title = "Feed plants".into();
    let renamed = RoutinePatch {
        template: Some(template),
        ..Default::default()
    };
    for patch in [
        paused(true),
        paused(false),
        archived(true),
        archived(false),
        renamed,
        rule("FREQ=DAILY;INTERVAL=2"),
    ] {
        edit(&p.ea, &mut p.dba, rid, patch);
        settle(&mut p);
        assert!(open(&p.eb, &p.dbb, rid).is_empty());
    }
    let no_end = RoutinePatch {
        ends_at: Some(None),
        ..Default::default()
    };
    edit(&p.eb, &mut p.dbb, rid, no_end);
    settle(&mut p);
    let ahead = open(&p.ea, &p.dba, rid);
    assert!(!ahead.is_empty() && ahead.iter().all(|t| t.title == "Feed plants"));
    assert_settled(&mut p);
}
