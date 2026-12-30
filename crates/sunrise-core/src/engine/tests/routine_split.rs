//! A routine that a build before `DOC_SCHEMA_V` 37 split off another (#1465).
//!
//! Those builds continued a series as a second routine and named the first in
//! `split_from`, because the occurrences of both are keyed on it. This build
//! has no such field: it reads the root out of the unknown fields, where an
//! op brings it, and where the refold puts what an older vault held in a
//! column. Missing it would key the continuation on itself and generate
//! every one of its occurrences a second time.

use super::field_merge::{emit_patch, eref, patch, set, text};
use super::*;
use ciborium::value::Value;
use sunrise_domain::RoutineScope;

/// The continuation's id, as the older build derived one: of no meaning here.
const NEXT: [u8; 16] = [0x5b; 16];

/// A daily routine, split at its fourth occurrence by `core-v0.2.0`: the first
/// ends before it, and the second, which names the first as its root, goes on
/// with the occurrences already generated from there, moved over to it.
fn split(e: &Engine, db: &mut Db) -> (EntityRef, EntityRef) {
    let (first, _) = seed_routine(e, db);
    // What the older build's split required too.
    e.require_features(db, &["routine.series"], true).unwrap();
    let routine = routine_of(e, db, first).routine;
    let ids = occurrence_tasks(&routine, 14);
    let next = EntityRef::new(EntityKind::Routine, NEXT);
    let mut ended = routine.rrule.clone();
    let cut = routine.anchor_civil().unwrap();
    let day = |n: i64| cut.checked_add(jiff::Span::new().days(n)).unwrap();
    ended.until = Some(SunriseTime::floating(day(2)));
    let ops = [
        patch(first, false, vec![("rrule", set(cbor(&ended)))]),
        patch(
            next,
            true,
            vec![
                ("template.title", set(text(&routine.template.title))),
                ("template.stream_id", set(eref(stream_ref(5)))),
                ("rrule", set(cbor(&routine.rrule))),
                ("timezone", set(text("UTC"))),
                ("starts_at", set(cbor(&SunriseTime::zoned(day(3), "UTC")))),
                ("catchup_policy", set(text("skip"))),
                ("split_from", set(eref(first))),
            ],
        ),
    ];
    for op in &ops {
        emit_patch(e, db, &META_STREAM, op);
    }
    for (id, _) in &ids[3..] {
        let mut op = patch(*id, false, vec![("routine_id", set(eref(next)))]);
        if let InnerOp::Patch(p) = &mut op {
            p.origin = Some(crate::inner_op::PatchPayload::GENERATED.to_owned());
        }
        emit_patch(e, db, stream_ref(5).bytes(), &op);
    }
    (first, next)
}

fn cbor<T: serde::Serialize>(v: &T) -> Value {
    Value::serialized(v).unwrap()
}

/// The two routines go on as the series they were: generation makes nothing
/// twice and takes nothing back, a later horizon continues the second one, and
/// an edit of it reaches its occurrences.
#[track_caller]
fn assert_one_series(
    e: &Engine,
    db: &mut Db,
    clock: &FakeClock,
    first: EntityRef,
    next: EntityRef,
) {
    let root = routine_of(e, db, first).routine;
    let routine = routine_of(e, db, next).routine;
    assert_eq!(routine.series_root(), first);
    let held = live_task_ids(db);
    assert_eq!(held.len(), 14);
    let ops = op_count(db);
    let now_ms = clock.now_ms();
    e.apply(db, Command::MaterializeRoutines { now_ms })
        .unwrap();
    assert_eq!(live_task_ids(db), held, "generated twice, or taken back");
    assert_eq!(op_count(db), ops);

    set_clock(clock, now_ms + 2 * DAY_MS.unsigned_abs());
    let now_ms = clock.now_ms();
    e.apply(db, Command::MaterializeRoutines { now_ms })
        .unwrap();
    let later = live_task_ids(db);
    assert_eq!(later.len(), 16, "one for each day since");
    let mut days = BTreeSet::new();
    for id in &later {
        let t = task_of(e, db, EntityRef::new(EntityKind::Task, *id));
        let of = if t.routine_id == Some(next) {
            &routine
        } else {
            &root
        };
        let key = of.occurrence_key_of(&t.id, t.routine_occurrence.unwrap());
        assert!(days.insert(key.expect("its routine has it")), "one a day");
    }

    let weekly = RoutinePatch {
        rrule: Some(RRule::parse("FREQ=WEEKLY").unwrap()),
        ..Default::default()
    };
    let scope = RoutineScope::All;
    let id = next;
    e.apply(
        db,
        Command::UpdateRoutine {
            id,
            scope,
            patch: weekly,
        },
    )
    .unwrap();
    for t in later
        .iter()
        .map(|id| task_of(e, db, EntityRef::new(EntityKind::Task, *id)))
    {
        let kept = t.routine_id == Some(first)
            || routine_of(e, db, next)
                .occurrence_key_of(&t.id, t.routine_occurrence.unwrap())
                .is_some();
        assert_eq!(!t.deleted, kept, "{:?}", t.planned_at);
    }
    e.assert_rebuild_identity(db);
}

/// As a peer on `core-v0.2.0` writes it: the root comes in with the op.
#[test]
fn a_routine_an_older_peer_split_is_not_generated_twice() {
    let mut p = synced_pair(ROOT, true);
    let (first, next) = split(&p.ea, &mut p.dba);
    sync(&mut p);
    assert_one_series(&p.eb, &mut p.dbb, &p.cb, first, next);
}

/// As a vault the build before this one kept: the root is in a column, which
/// migration 0064 drops, and in no unknown field until the refold at open.
#[test]
fn a_routine_split_in_an_older_vault_is_not_generated_twice() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vault.db");
    let open = || Db::open(&path, &VaultRootKey::from_bytes(ROOT)).unwrap();
    let clock = Arc::new(FakeClock(PLMutex::new(T0)));
    let e = engine_seeded(ROOT, [1u8; 32], clock.clone());
    let mut db = open();
    e.advertise_features(&mut db).unwrap();
    let (first, next) = split(&e, &mut db);
    db.conn()
        .execute_batch(crate::test_support::UNDO_0066)
        .unwrap();
    db.conn()
        .execute_batch(
            "DROP TABLE stream_key_holders;
             DROP TABLE stream_key_origins;
             DROP TABLE stream_key_revocations;
             DROP TABLE stream_key_identities;
             DROP TABLE shut_out_identities;
             DROP TABLE stream_key_statements_read;
             DROP VIEW cut_off_devices;
             DROP TABLE replaced_identities;
             DROP TABLE key_requests;
             DROP TABLE identity_choices;
             DROP TABLE paired_here;
             DROP TABLE identity_removals_shown;
             DROP INDEX identity_transitions_by_arrival;
             ALTER TABLE identity_transitions DROP COLUMN arrived;
             ALTER TABLE identity_transitions DROP COLUMN answered;
             ALTER TABLE devices DROP COLUMN first_heard_ms;
             DROP TABLE pin_repairs;
             DELETE FROM schema_history WHERE storage_v >= 64;
             ALTER TABLE tasks DROP COLUMN never_stale;
             ALTER TABLE routines ADD COLUMN streak_counter INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE routines ADD COLUMN last_completed_at_ms INTEGER;
             ALTER TABLE routines ADD COLUMN last_completed_at_kind TEXT;
             ALTER TABLE routines ADD COLUMN last_completed_at_tz TEXT;
             ALTER TABLE routines ADD COLUMN last_completed_at_civil TEXT;
             ALTER TABLE routines ADD COLUMN skip_dates BLOB;
             ALTER TABLE routines ADD COLUMN split_from BLOB;
             UPDATE schema_meta SET storage_v = 63;",
        )
        .unwrap();
    db.conn()
        .execute(
            "UPDATE routines SET split_from = ?1, extra = NULL WHERE id = ?2",
            params![&first.bytes()[..], &next.bytes()[..]],
        )
        .unwrap();
    db.conn()
        .execute(
            "INSERT OR REPLACE INTO projection_rebuild (id, fold_v, done_at_ms) VALUES (1, 11, 0)",
            [],
        )
        .unwrap();
    drop(db);

    let mut db = open();
    assert_ne!(
        routine_of(&e, &db, next).series_root(),
        first,
        "the column is gone, so only the refold can bring it back"
    );
    e.rebuild_if_stale(&mut db).unwrap();
    assert_one_series(&e, &mut db, &clock, first, next);
}
