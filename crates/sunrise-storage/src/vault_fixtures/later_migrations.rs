//! The tests of later migrations, each over the committed fixture at the
//! version before it.

use std::fs;

use super::contents::{STREAM_ALPHA, TASK_IN_ALPHA, VAULT_META_STREAM};
use super::seed::{BLOCK_NO_STREAM, INBOX_SENTINEL, TASK_NO_STREAM};
use super::{fixture_dir, fixture_key, fixture_name, open_migrated, row_count, stamped_storage_v};
use crate::db::Db;

/// Migration 0041 (#506, ADR-0066 §2) over a real v40 vault: the routine's
/// times gain the kinds their bare instants mean, a zoned anchor and end in
/// the routine's own zone and an instant pause and last completion, the
/// stream's pause is an instant, and every `*_civil` column starts NULL, for
/// the rebuild at the next open to fill from the ops.
#[test]
fn a_v40_vaults_routine_and_stream_times_gain_their_kinds_and_empty_civil_columns() {
    let (_dir, db) = open_migrated(&fixture_name(40));
    let one = |sql: &str| -> Option<String> {
        db.conn()
            .query_row(sql, [], |r| r.get(0))
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
    };
    let zone = one("SELECT timezone FROM routines");
    assert_eq!(
        one("SELECT starts_at_kind FROM routines").as_deref(),
        Some("zoned")
    );
    assert_eq!(
        one("SELECT starts_at_tz FROM routines"),
        zone,
        "pinned in its zone"
    );
    assert_eq!(
        one("SELECT ends_at_kind FROM routines").as_deref(),
        Some("zoned")
    );
    assert_eq!(one("SELECT ends_at_tz FROM routines"), zone);
    assert_eq!(
        one("SELECT paused_until_kind FROM routines").as_deref(),
        Some("instant")
    );
    assert_eq!(
        one("SELECT last_completed_at_kind FROM routines").as_deref(),
        Some("instant")
    );
    assert_eq!(
        one("SELECT paused_until_kind FROM streams WHERE paused_until_ms IS NOT NULL").as_deref(),
        Some("instant")
    );
    for (table, col) in [
        ("tasks", "planned_at_civil"),
        ("tasks", "hard_due_at_civil"),
        ("tasks", "completed_at_civil"),
        ("blocks", "starts_at_civil"),
        ("blocks", "ends_at_civil"),
        ("routines", "starts_at_civil"),
        ("routines", "ends_at_civil"),
        ("streams", "paused_until_civil"),
    ] {
        let set: i64 = db
            .conn()
            .query_row(
                &format!("SELECT count(*) FROM {table} WHERE {col} IS NOT NULL"),
                [],
                |r| r.get(0),
            )
            .unwrap_or_else(|e| panic!("`{table}.{col}` after 0041: {e}"));
        assert_eq!(set, 0, "`{table}.{col}` starts NULL");
    }
}

/// Migration 0042 (#340) over a real v41 vault: every task gains a
/// `sort_order` that starts NULL, never placed, with no key invented for it,
/// and the manual-order index exists.
#[test]
fn a_v41_vaults_tasks_gain_an_unplaced_sort_order_and_its_index() {
    let (_dir, db) = open_migrated(&fixture_name(41));
    let placed: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM tasks WHERE sort_order IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(placed, 0, "no task is placed by the migration");
    assert!(row_count(&db, "tasks") > 0, "the fixture's tasks survive");
    let index: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM sqlite_master
             WHERE type = 'index' AND name = 'tasks_by_stream_sort_order'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(index, 1);
}

/// Migration 0043 (#341) over a real v42 vault: the `saved_views` table
/// exists, empty, with the index the list reads.
#[test]
fn a_v42_vault_gains_an_empty_saved_views_table() {
    let (_dir, db) = open_migrated(&fixture_name(42));
    assert_eq!(row_count(&db, "saved_views"), 0);
    assert!(row_count(&db, "tasks") > 0, "the fixture's tasks survive");
    let index: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM sqlite_master
             WHERE type = 'index' AND name = 'saved_views_live'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(index, 1);
}

/// Migration 0044 (#332, ADR-0046) over a real v43 vault: a task and a block
/// in the Inbox sentinel belong to no stream after it, their bindings survive
/// the table rebuild, the sentinel's synthetic `streams` row is gone, every
/// other row keeps its stream, and the two new columns start NULL. Every
/// index the rebuilt tables had is back.
#[test]
fn a_v43_vaults_inbox_rows_have_no_stream_after_0044() {
    let (_dir, db) = open_migrated(&fixture_name(43));
    let stream_of = |table: &str, id: &[u8; 16]| -> Option<Vec<u8>> {
        db.conn()
            .query_row(
                &format!("SELECT stream_id FROM {table} WHERE id = ?"),
                rusqlite::params![id.to_vec()],
                |r| r.get(0),
            )
            .unwrap_or_else(|e| panic!("`{table}` row: {e}"))
    };
    assert_eq!(stream_of("tasks", &TASK_NO_STREAM), None);
    assert_eq!(stream_of("blocks", &BLOCK_NO_STREAM), None);
    assert_eq!(
        stream_of("tasks", &TASK_IN_ALPHA),
        Some(STREAM_ALPHA.to_vec()),
        "a task in a real stream keeps it"
    );
    let sentinel_rows: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM streams WHERE stream_id = ?",
            rusqlite::params![INBOX_SENTINEL.to_vec()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(sentinel_rows, 0, "the private domain has no stream row");
    let alpha_rows: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM streams WHERE stream_id = ? AND rehomed_to IS NULL",
            rusqlite::params![STREAM_ALPHA.to_vec()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(alpha_rows, 1, "a stream keeps its row, re-homing nothing");
    let memberships: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM task_contexts WHERE task_id IN (?, ?)",
            rusqlite::params![TASK_NO_STREAM.to_vec(), TASK_IN_ALPHA.to_vec()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        memberships, 2,
        "the rebuild carries every membership across"
    );
    let bindings: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM block_tasks WHERE block_id = ?",
            rusqlite::params![BLOCK_NO_STREAM.to_vec()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(bindings, 1, "and every binding");
    let triaged: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM tasks WHERE triaged_at_ms IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(triaged, 0, "no task is triaged by the migration");
    for index in [
        "tasks_by_stream",
        "tasks_by_due",
        "tasks_by_stream_sort_order",
        "blocks_by_time",
        "blocks_by_end",
    ] {
        let n: i64 = db
            .conn()
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = ?",
                [index],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "`{index}` is rebuilt");
    }
    let leftovers: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE name LIKE '%_0044'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(leftovers, 0, "no scratch table outlives the migration");
}

/// Migration 0045 (#334, ADR-0047 §1) over a real v44 vault: the plan and
/// the hard deadline are the old `scheduled_at` and `due_at`, every one of
/// their four columns carried across byte for byte; the soft deadline starts
/// NULL for every task, so no task gains a target; and the two deadline
/// indexes exist, `tasks_by_due` now over the hard deadline.
#[test]
fn a_v44_vaults_task_times_are_the_plan_and_the_hard_deadline_after_0045() {
    let (_dir, db) = open_migrated(&fixture_name(44));
    let row: (i64, String, String, String, i64, String, String, String) = db
        .conn()
        .query_row(
            "SELECT planned_at_ms, planned_at_kind, planned_at_tz, planned_at_civil,
                    hard_due_at_ms, hard_due_at_kind, hard_due_at_tz, hard_due_at_civil
             FROM tasks WHERE id = ?",
            rusqlite::params![TASK_IN_ALPHA.to_vec()],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            },
        )
        .expect("the seeded task");
    assert_eq!(
        row,
        (
            1_700_000_600_000,
            "instant".into(),
            "Europe/Paris".into(),
            "2023-11-15T01:00:00".into(),
            1_700_000_700_000,
            "date".into(),
            "UTC".into(),
            "2023-11-16".into(),
        ),
        "scheduled_at is planned_at and due_at is hard_due_at, unchanged"
    );
    let targets: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM tasks
             WHERE target_at_ms IS NOT NULL OR target_at_kind IS NOT NULL
                OR target_at_tz IS NOT NULL OR target_at_civil IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(targets, 0, "no task gets a target_at");
    let old: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM pragma_table_info('tasks')
             WHERE name LIKE 'scheduled_at%' OR name LIKE 'due_at%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(old, 0, "no column keeps an old name");
    for (index, column) in [
        ("tasks_by_due", "hard_due_at_ms"),
        ("tasks_by_target", "target_at_ms"),
    ] {
        let sql: String = db
            .conn()
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'index' AND name = ?",
                [index],
                |r| r.get(0),
            )
            .unwrap_or_else(|e| panic!("`{index}`: {e}"));
        assert!(sql.contains(column), "`{index}` indexes `{column}`: {sql}");
    }
}

/// Migration 0046 (#335, ADR-0047 §4) over a real v45 vault: every task
/// gains a drop reason and a triage acknowledgement that start NULL, so no
/// task reads as dropped with a reason or kept, and every other column is as
/// it was.
#[test]
fn a_v45_vaults_tasks_gain_an_empty_drop_reason_and_keep_after_0046() {
    let (_dir, db) = open_migrated(&fixture_name(45));
    let set: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM tasks
             WHERE cancel_reason IS NOT NULL OR late_acknowledged_at_ms IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        set, 0,
        "no task is dropped with a reason or kept by the migration"
    );
    let target: Option<String> = db
        .conn()
        .query_row(
            "SELECT target_at_kind FROM tasks WHERE id = ?",
            rusqlite::params![TASK_IN_ALPHA.to_vec()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        target.as_deref(),
        Some("all_day"),
        "0045's columns are kept"
    );
}

/// Migration 0047 (#331) over a real v46 vault: every existing task gains a
/// hard-constraint flag of 0, none having been generated with it, and every
/// existing routine a `split_from` of NULL, none having been split. The
/// fixture holds tasks and routines, so neither assertion is vacuous.
#[test]
fn a_v46_vaults_tasks_gain_an_unviolated_hard_constraint_and_routines_no_split_after_0047() {
    let (_dir, db) = open_migrated(&fixture_name(46));
    let count = |sql: &str| -> i64 {
        db.conn()
            .query_row(sql, [], |r| r.get(0))
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
    };
    let tasks = row_count(&db, "tasks");
    assert!(tasks > 0, "the fixture's tasks survive");
    assert_eq!(
        count("SELECT count(*) FROM tasks WHERE hard_constraint_violated = 0"),
        tasks,
        "every task starts unviolated"
    );
    let routines = row_count(&db, "routines");
    assert!(routines > 0, "the fixture's routines survive");
    assert_eq!(
        count("SELECT count(*) FROM routines WHERE split_from IS NULL"),
        routines,
        "no routine starts split"
    );
}

/// Migration 0048 (#454, ADR-0058 §3) over a real v47 vault: every ledger
/// row survives the rebuild as an ordinary row, with no identity and no
/// signature, every register row starts as not revoked by authority, and the
/// row's identity now includes the identity an authority row names, so an
/// authority row at an ordinary row's stamp is a second row and a second copy
/// of the ordinary row is still refused.
#[test]
fn a_v47_vaults_revocations_stay_ordinary_and_gain_an_authority_identity_after_0048() {
    let (_dir, db) = open_migrated(&fixture_name(47));
    let count = |sql: &str| -> i64 {
        db.conn()
            .query_row(sql, [], |r| r.get(0))
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
    };
    let ledger = row_count(&db, "device_revoke_ops");
    assert!(ledger > 0, "the fixture's ledger survives");
    assert_eq!(
        count(
            "SELECT count(*) FROM device_revoke_ops
             WHERE authority_identity_id IS NULL AND authority_sig IS NULL"
        ),
        ledger,
        "every existing row is ordinary"
    );
    let register = row_count(&db, "device_revocations");
    assert!(register > 0, "the fixture's register survives");
    assert_eq!(
        count("SELECT count(*) FROM device_revocations WHERE by_authority = 0"),
        register,
        "no existing revocation is by authority"
    );

    let copy = |authority: Option<&[u8]>| {
        db.conn().execute(
            "INSERT OR IGNORE INTO device_revoke_ops
                 (op_hlc_ms, op_hlc_logical, sender, revoked_device_id, reason,
                  recorded_at_ms, authority_identity_id, authority_sig)
             SELECT op_hlc_ms, op_hlc_logical, sender, revoked_device_id, reason,
                    recorded_at_ms, ?1, ?2
             FROM device_revoke_ops LIMIT 1",
            rusqlite::params![authority, authority.map(|_| [0u8; 64].to_vec())],
        )
    };
    assert_eq!(copy(None).unwrap(), 0, "an ordinary row is stored once");
    assert_eq!(
        copy(Some(&[0x2b; 16])).unwrap(),
        1,
        "an authority row at the same stamp is a row of its own"
    );
}

/// Migration 0049 (#1147) over a real v48 vault: every existing block gains
/// the eight columns of its kind, series and import fields, each NULL, no
/// build before it having written one. The fixture holds blocks, so the
/// assertion is not vacuous.
#[test]
fn a_v48_vaults_blocks_gain_no_kind_series_or_import_fields_after_0049() {
    let (_dir, db) = open_migrated(&fixture_name(48));
    let blocks = row_count(&db, "blocks");
    assert!(blocks > 0, "the fixture's blocks survive");
    let unset: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM blocks
             WHERE kind IS NULL AND rrule_cbor IS NULL AND exceptions IS NULL
               AND split_from IS NULL AND location IS NULL AND notes IS NULL
               AND source IS NULL AND external_id IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(unset, blocks, "no block starts with one of the fields");
}

/// Migration 0050 (#1158) over a real v49 vault: the planner's commit tables
/// arrive empty, since no build before it committed a plan it kept, and the
/// vault's blocks and tasks are left as they were.
#[test]
fn a_v49_vault_gains_empty_planner_commit_tables_after_0050() {
    let (_dir, db) = open_migrated(&fixture_name(49));
    assert!(row_count(&db, "tasks") > 0, "the fixture's tasks survive");
    assert!(row_count(&db, "blocks") > 0, "the fixture's blocks survive");
    for table in ["planner_commits", "planner_commit_fields"] {
        assert_eq!(row_count(&db, table), 0, "`{table}` starts empty");
    }
}

/// Migration 0051 (#1162) over a real v50 vault: every existing binding is
/// kept as a binding to the whole block, the empty `occurrence_key`, no build
/// before it having written an occurrence binding; the key joins the row's
/// identity, and the index on the task is recreated.
#[test]
fn a_v50_vaults_bindings_stay_whole_block_bindings_after_0051() {
    let (_dir, db) = open_migrated(&fixture_name(50));
    let bindings = row_count(&db, "block_tasks");
    assert!(bindings > 0, "the fixture's bindings survive");
    let whole: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM block_tasks WHERE occurrence_key = ''",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(whole, bindings, "every binding is to the whole block");
    let (block, task): (Vec<u8>, Vec<u8>) = db
        .conn()
        .query_row(
            "SELECT block_id, task_id FROM block_tasks LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO block_tasks (block_id, task_id, occurrence_key)
             VALUES (?, ?, '2023-11-15T22:35')",
            rusqlite::params![block, task],
        )
        .expect("the same task bound to one occurrence is a row of its own");
    let index: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM sqlite_master
             WHERE type = 'index' AND name = 'block_tasks_by_task'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(index, 1, "the index on the task is recreated");
}

/// Migration 0052 (#1128, ADR-0051) over a real v51 vault: the `places`
/// table exists, empty, with the index the list reads, and every row the
/// fixture held survives. No column of it, or of any table, holds presence.
#[test]
fn a_v51_vault_gains_an_empty_places_table() {
    let (_dir, db) = open_migrated(&fixture_name(51));
    assert_eq!(row_count(&db, "places"), 0);
    assert!(row_count(&db, "tasks") > 0, "the fixture's tasks survive");
    let index: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM sqlite_master
             WHERE type = 'index' AND name = 'places_live'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(index, 1);
    let presence: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM sqlite_master m, pragma_table_info(m.name) c
             WHERE m.type = 'table' AND (c.name LIKE '%presen%' OR c.name LIKE '%inside%')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        presence, 0,
        "no column records whether the user is at a place"
    );
}

/// Migration 0053 (#383, ADR-0056 §2) over a real v52 vault: every ledger row
/// survives as a revocation, and the row's identity now includes its kind, so
/// a withdrawal at a revocation's stamp is a second row, a second copy of the
/// revocation is still refused, and a kind that is neither is refused.
#[test]
fn a_v52_vaults_ledger_rows_are_revocations_and_gain_a_kind_after_0053() {
    let (_dir, db) = open_migrated(&fixture_name(52));
    let ledger = row_count(&db, "device_revoke_ops");
    assert!(ledger > 0, "the fixture's ledger survives");
    let revocations: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM device_revoke_ops WHERE kind = 'revoke'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(revocations, ledger, "every existing row is a revocation");

    let copy = |kind: &str| {
        db.conn().execute(
            "INSERT OR IGNORE INTO device_revoke_ops
                 (op_hlc_ms, op_hlc_logical, sender, revoked_device_id, reason,
                  recorded_at_ms, authority_identity_id, authority_sig, kind)
             SELECT op_hlc_ms, op_hlc_logical, sender, revoked_device_id, '',
                    recorded_at_ms, authority_identity_id, authority_sig, ?1
             FROM device_revoke_ops LIMIT 1",
            rusqlite::params![kind],
        )
    };
    assert_eq!(copy("revoke").unwrap(), 0, "a revocation is stored once");
    assert_eq!(
        copy("withdraw").unwrap(),
        1,
        "a withdrawal at the same stamp is a row of its own"
    );
    // A plain `INSERT`, because `OR IGNORE` skips a CHECK failure silently.
    let neither = db.conn().execute(
        "INSERT INTO device_revoke_ops
             (op_hlc_ms, op_hlc_logical, sender, revoked_device_id, reason,
              recorded_at_ms, kind)
         VALUES (1, 0, x'01', x'02', '', 1, 'undo')",
        [],
    );
    assert!(neither.is_err(), "a kind that is neither is refused");
}

/// Migration 0054 (#1244, ADR-0073) over a real v53 vault: the `shifts`
/// table exists, empty, with the index the list reads, and every routine the
/// fixture held survives with the default policy, `pause`.
#[test]
fn a_v53_vault_gains_an_empty_shifts_table_and_paused_routines() {
    let (_dir, db) = open_migrated(&fixture_name(53));
    assert_eq!(row_count(&db, "shifts"), 0);
    let routines = row_count(&db, "routines");
    assert!(routines > 0, "the fixture's routines survive");
    let paused: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM routines WHERE shift_policy = 'pause'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(paused, routines, "every existing routine reads as `pause`");
    let index: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM sqlite_master
             WHERE type = 'index' AND name = 'shifts_live'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(index, 1);
}

/// Migration 0055 (#1299, ADR-0056 §5) over a real v54 vault: the
/// `relay_reinstatement_intents` queue exists and starts empty, the
/// revocation queue it inverts keeps the row the fixture queued, and a new
/// row reads as not refused.
#[test]
fn a_v54_vault_gains_an_empty_reinstatement_queue_beside_its_revocation_queue() {
    let (_dir, db) = open_migrated(&fixture_name(54));
    assert_eq!(row_count(&db, "relay_reinstatement_intents"), 0);
    assert!(
        row_count(&db, "relay_revocation_intents") > 0,
        "the fixture's queued revocation survives"
    );
    db.conn()
        .execute(
            "INSERT INTO relay_reinstatement_intents (device_id, created_at_ms) VALUES (X'01', 1)",
            [],
        )
        .unwrap();
    let (attempts, refused): (i64, Option<i64>) = db
        .conn()
        .query_row(
            "SELECT attempts, refused_at_ms FROM relay_reinstatement_intents",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((attempts, refused), (0, None));
}

/// Migration 0056 (#1335) over a real v55 vault: the held share keys and the
/// outgoing shares' relay grant ids start empty, `stream_keys` keeps every
/// row the fixture holds, and a held key at an epoch `stream_keys` also has
/// for the same Stream id sits beside it rather than colliding with it.
#[test]
fn a_v55_vault_gains_empty_share_tables_beside_its_own_stream_keys() {
    let (_dir, db) = open_migrated(&fixture_name(55));
    assert_eq!(row_count(&db, "held_share_keys"), 0);
    assert_eq!(row_count(&db, "share_relay_grants"), 0);
    let own_keys = row_count(&db, "stream_keys");
    assert!(own_keys > 0, "the fixture's own Stream keys survive");

    let (stream_id, epoch, wrapped): (Vec<u8>, i64, Vec<u8>) = db
        .conn()
        .query_row(
            "SELECT stream_id, epoch, wrapped FROM stream_keys LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO held_share_keys (granter_identity_id, stream_id, epoch, wrapped,
                 relay_grant_id, name, color, expires_at_ms, accepted_at_ms)
             VALUES (X'01', ?1, ?2, ?3, X'02', 'Garden', 'teal', NULL, 1)",
            rusqlite::params![stream_id, epoch, wrapped],
        )
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO share_relay_grants (stream_id, recipient_identity_id,
                 relay_grant_id, created_at_ms)
             VALUES (?1, X'03', X'04', 1)",
            rusqlite::params![stream_id],
        )
        .unwrap();
    assert_eq!(row_count(&db, "stream_keys"), own_keys);
    assert_eq!(row_count(&db, "held_share_keys"), 1);
    assert_eq!(row_count(&db, "share_relay_grants"), 1);
}

/// Migration 0057 (#1337) over a real v56 vault: the shared-Stream readers
/// and what they believe start empty, the held share keys the fixture holds
/// survive, and a reader keyed like a held share sits beside it.
#[test]
fn a_v56_vault_gains_empty_shared_stream_readers_beside_its_held_shares() {
    let (_dir, db) = open_migrated(&fixture_name(56));
    for table in [
        "shared_stream_readers",
        "shared_stream_identities",
        "shared_stream_writers",
        "shared_stream_pending",
    ] {
        assert_eq!(row_count(&db, table), 0, "{table} starts empty");
    }
    let held = row_count(&db, "held_share_keys");
    assert!(held > 0, "the fixture's held share keys survive");

    let (granter, stream_id): (Vec<u8>, Vec<u8>) = db
        .conn()
        .query_row(
            "SELECT granter_identity_id, stream_id FROM held_share_keys LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO shared_stream_readers (granter_identity_id, stream_id,
                 granter_id_s_pub, grant_revoked_at_ms)
             VALUES (?1, ?2, X'05', NULL)",
            rusqlite::params![granter, stream_id],
        )
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO shared_stream_pending (granter_identity_id, stream_id,
                 device_id, seq, envelope, received_at_ms)
             VALUES (?1, ?2, X'06', 1, X'07', 1)",
            rusqlite::params![granter, stream_id],
        )
        .unwrap();
    assert_eq!(row_count(&db, "held_share_keys"), held);
    assert_eq!(row_count(&db, "shared_stream_readers"), 1);
    assert_eq!(row_count(&db, "shared_stream_pending"), 1);
}

/// Migration 0058 (#1339) over a real v57 vault whose log holds no share
/// grant: the index on `ops (stream_id, inner_kind)` exists and a read of
/// one stream's ops by kind seeks it, the op log survives, and no Stream is
/// named.
#[test]
fn a_v57_vault_without_a_share_grant_gains_the_kind_index_and_names_no_stream() {
    let (_dir, db) = open_migrated(&fixture_name(57));
    let indexed: bool = db
        .conn()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master
                 WHERE type = 'index' AND name = 'ops_by_stream_inner_kind')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(indexed);
    assert_eq!(row_count(&db, "ops"), 1, "the fixture's op survives");
    assert_eq!(row_count(&db, "share_named_streams"), 0);

    let plan: Vec<String> = db
        .conn()
        .prepare(
            "EXPLAIN QUERY PLAN SELECT 1 FROM ops
             WHERE stream_id = ? AND inner_kind = 'share.grant'",
        )
        .unwrap()
        .query_map([&VAULT_META_STREAM[..]], |r| r.get(3))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert!(
        plan.iter().any(|p| p.contains("ops_by_stream_inner_kind")),
        "the read by stream and kind seeks the index: {plan:?}"
    );
}

/// Migration 0058 (#1339) over a v57 vault whose log already holds a share
/// grant: the Stream the grant names is sealed inside its envelope, so the
/// set holds only the empty blob that stands for every Stream.
#[test]
fn a_v57_vault_with_a_share_grant_names_every_stream_until_the_engine_reads_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let name = fixture_name(57);
    let path = dir.path().join(&name);
    fs::copy(fixture_dir().join(&name), &path).expect("copy");
    {
        let raw = Db::open_unmigrated(&path, &fixture_key()).expect("key the copy");
        assert_eq!(stamped_storage_v(&raw), 57);
        raw.conn()
            .execute(
                "UPDATE ops SET stream_id = ?, inner_kind = 'share.grant', target_kind = 'person'",
                [&VAULT_META_STREAM[..]],
            )
            .unwrap();
    }
    let db = Db::open(&path, &fixture_key()).expect("migrate the copy");
    let named: Vec<Vec<u8>> = db
        .conn()
        .prepare("SELECT stream_id FROM share_named_streams")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(named, vec![Vec::<u8>::new()]);
}

/// Migration 0059 (#1346) over a real v58 vault: the waiting envelope the
/// fixture holds is copied as it is, and another envelope claiming the same
/// device and `seq` now sits beside it, while the same bytes again are still
/// one row.
#[test]
fn a_v58_vaults_waiting_envelope_survives_and_a_sibling_sits_beside_it() {
    let (_dir, db) = open_migrated(&fixture_name(58));
    let kept = pending_rows(&db);
    assert_eq!(kept.len(), 1, "the fixture's waiting envelope survives");
    let (granter, stream_id, device_id, seq, envelope, received_at_ms) = kept[0].clone();
    assert_eq!(envelope, b"pending envelope".to_vec());
    assert_eq!((seq, received_at_ms), (4, 200));

    let keep = |bytes: &[u8]| -> usize {
        db.conn()
            .execute(
                "INSERT OR IGNORE INTO shared_stream_pending (granter_identity_id, stream_id,
                     device_id, seq, envelope, received_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, 201)",
                rusqlite::params![granter, stream_id, device_id, seq, bytes],
            )
            .unwrap()
    };
    assert_eq!(keep(b"another envelope"), 1, "a sibling is kept beside it");
    assert_eq!(keep(&envelope), 0, "the same bytes are one row");
    let after = pending_rows(&db);
    assert_eq!(after.len(), 2);
    assert_eq!(after[1], kept[0], "the copied row is unchanged");
}

/// A row of `shared_stream_pending`, every column in its declared order.
type Pending = (Vec<u8>, Vec<u8>, Vec<u8>, i64, Vec<u8>, i64);

/// Every waiting row, ordered by its envelope's bytes.
fn pending_rows(db: &Db) -> Vec<Pending> {
    db.conn()
        .prepare(
            "SELECT granter_identity_id, stream_id, device_id, seq, envelope, received_at_ms
             FROM shared_stream_pending ORDER BY envelope",
        )
        .unwrap()
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}
