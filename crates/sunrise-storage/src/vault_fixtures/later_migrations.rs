//! The tests of later migrations, each over the committed fixture at the
//! version before it. The shared-Stream migrations, 0056 to 0059, are in
//! `shared_stream_migrations.rs`.

use super::contents::{STREAM_ALPHA, TASK_IN_ALPHA};
use super::seed::{BLOCK_NO_STREAM, INBOX_SENTINEL, TASK_NO_STREAM};
use super::{fixture_dir, fixture_key, fixture_name, open_migrated, row_count};
use crate::backup::replaced::ReplacedVault;
use crate::db::Db;

/// Migration 0041 (#506, ADR-0066 §2) over a real v40 vault: the routine's
/// times gain the kinds their bare instants mean, a zoned anchor and end in
/// the routine's own zone and an instant pause, the stream's pause is an
/// instant, and every `*_civil` column starts NULL, for the rebuild at the next
/// open to fill from the ops. Migration 0064 has since dropped the last
/// completion's columns.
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
/// hard-constraint flag of 0, none having been generated with it. The
/// routine's `split_from` it added is dropped by 0064.
#[test]
fn a_v46_vaults_tasks_gain_an_unviolated_hard_constraint_after_0047() {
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

/// Migration 0064 (#1465) over a real v63 vault: the routines survive without
/// the columns their streak keys, skipped keys and rule already say, and keep
/// those.
#[test]
fn a_v63_vaults_routines_lose_their_derived_columns_after_0064() {
    let (_dir, db) = open_migrated(&fixture_name(63));
    let count = |sql: &str| -> i64 {
        db.conn()
            .query_row(sql, [], |r| r.get(0))
            .unwrap_or_else(|e| panic!("{sql}: {e}"))
    };
    let routines = row_count(&db, "routines");
    assert!(routines > 0, "the fixture's routines survive");
    assert_eq!(
        count(
            "SELECT count(*) FROM routines
             WHERE skipped_keys IS NOT NULL AND streak_state IS NOT NULL"
        ),
        routines
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM pragma_table_info('routines')
             WHERE name IN ('streak_counter', 'skip_dates', 'split_from')
                OR name LIKE 'last_completed_at%'"
        ),
        0
    );
}

/// Migration 0066 (#1490) over a real v64 vault: what records a file being
/// written and one being removed starts empty, every blob the cache holds
/// counts as whole, and a queued upload has no refusal to show.
#[test]
fn a_v64_vaults_attachments_are_whole_and_none_is_being_written_or_removed() {
    let (_dir, db) = open_migrated(&fixture_name(64));
    assert_eq!(row_count(&db, "blob_staging"), 0);
    assert_eq!(row_count(&db, "blob_removals"), 0);
    assert_eq!(row_count(&db, "blob_returns"), 0);
    let count = |sql: &str| -> i64 { db.conn().query_row(sql, [], |r| r.get(0)).unwrap() };
    assert!(row_count(&db, "attachments") > 0);
    let unnoted = "SELECT count(*) FROM attachments a WHERE NOT EXISTS
        (SELECT 1 FROM blob_checks WHERE blob_id = a.blob_id)";
    assert_eq!(count(unnoted), 0, "each is looked at once");
    let cached = row_count(&db, "blob_cache");
    assert!(cached > 0, "the fixture's cached blob survives");
    assert_eq!(
        count("SELECT count(*) FROM blob_cache WHERE complete = 1"),
        cached
    );
    let queued = row_count(&db, "blob_uploads");
    assert!(queued > 0, "the fixture's queued upload survives");
    assert_eq!(
        count("SELECT count(*) FROM blob_uploads WHERE last_error IS NULL"),
        queued
    );
}

/// Migration 0067 (#1473) over a real v64 vault: every task the fixture held
/// survives, and none of them is exempt from going stale.
#[test]
fn a_v64_vault_gains_tasks_that_can_go_stale() {
    let (_dir, db) = open_migrated(&fixture_name(64));
    let tasks = row_count(&db, "tasks");
    assert!(tasks > 0, "the fixture's tasks survive");
    let exempt: i64 = db
        .conn()
        .query_row("SELECT count(*) FROM tasks WHERE never_stale", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(exempt, 0);
}

/// Migration 0068 (#1558) over a real v64 vault: what the two older tables said
/// of each key is in the new one, and they keep what they had.
#[test]
fn a_v64_vaults_key_holders_are_carried_by_0068() {
    let (_dir, db) = open_migrated(&fixture_name(64));
    let kept = |table| row_count(&db, table);
    assert_eq!(
        (kept("stream_key_senders"), kept("key_envelope_recipients")),
        (1, 1)
    );
    // The one recipient in the fixture is the vault's own device, which is left
    // out.
    let proofs: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM stream_key_holders h JOIN stream_key_senders s
               ON s.stream_id = h.stream_id AND s.epoch = h.epoch AND s.key_id = h.key_id
              AND s.sender_device_id = h.holder_device_id
             WHERE h.named_by = h.holder_device_id",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!((proofs, kept("stream_key_holders")), (1, 1));
}

/// Each device an epoch was sealed to becomes a holder of every key held at that
/// epoch, named by nobody, and this device of none.
#[test]
fn an_epochs_recipients_become_holders_of_its_keys_in_0068() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE local_identity (device_id BLOB);
         CREATE TABLE stream_keys (stream_id BLOB, epoch INTEGER, key_id BLOB);
         CREATE TABLE stream_key_senders
             (stream_id BLOB, epoch INTEGER, key_id BLOB, sender_device_id BLOB);
         CREATE TABLE key_envelope_recipients (stream_id BLOB, epoch INTEGER, recipient BLOB);
         INSERT INTO local_identity VALUES (x'0a');
         INSERT INTO stream_keys VALUES (x'01', 1, x'11'), (x'01', 2, x'21'), (x'01', 2, x'22');
         INSERT INTO stream_key_senders VALUES (x'01', 2, x'21', x'0b');
         INSERT INTO key_envelope_recipients VALUES
             (x'01', 2, x'0b'), (x'01', 2, x'0c'), (x'01', 2, x'0a'), (x'01', 3, x'0c');",
    )
    .unwrap();
    conn.execute_batch(include_str!("../../migrations/0068_stream_key_holders.sql"))
        .unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT epoch || ':' || hex(key_id) || ':' || hex(holder_device_id) || ':'
                 || hex(named_by) FROM stream_key_holders ORDER BY 1",
        )
        .unwrap();
    let rows: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        rows,
        ["2:21:0B:", "2:21:0B:0B", "2:21:0C:", "2:22:0B:", "2:22:0C:"]
    );
}

/// Stream, epoch, key id, holder, and who named it.
type Statement = (Vec<u8>, u32, Vec<u8>, Vec<u8>, Vec<u8>);

/// A restore that replaced a file from before 0068 takes from it who holds each
/// key as the migration would have, this device left out (D3): its own row would
/// make a planted key count as the account's.
#[test]
fn a_replaced_file_from_before_0068_names_the_holders_the_migration_does() {
    let name = fixture_name(64);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(&name);
    std::fs::copy(fixture_dir().join(&name), &path).unwrap();
    // The fixture says who sent a key and does not hold it. Here it does, and
    // the key was sealed to a retired device as well as to this one.
    let older = rusqlite::Connection::open(&path).unwrap();
    Db::apply_sqlcipher_key(&older, &fixture_key()).unwrap();
    older
        .execute_batch(
            "INSERT INTO stream_keys (stream_id, epoch, key_id, wrapped, source, created_at_ms)
             SELECT stream_id, epoch, key_id, zeroblob(8), 'envelope', 1 FROM stream_key_senders;
             INSERT INTO key_envelope_recipients (stream_id, epoch, recipient, recorded_at_ms)
             SELECT stream_id, epoch, x'f7f7f7f7f7f7f7f7f7f7f7f7f7f7f7f7', 1
             FROM stream_key_senders;",
        )
        .unwrap();
    drop(older);
    let replaced = ReplacedVault::open(&path, &fixture_key()).unwrap();
    let mut read = Vec::new();
    replaced
        .for_each_stream_key(|key| {
            for (holder, named_by) in key.holders {
                read.push((
                    key.stream_id.to_vec(),
                    key.epoch,
                    key.key_id.clone(),
                    holder,
                    named_by,
                ));
            }
        })
        .unwrap();
    drop(replaced);
    read.sort();
    assert_eq!(read.len(), 2, "the sender and the retired device");

    let db = Db::open(&path, &fixture_key()).unwrap();
    let mut stmt = db
        .conn()
        .prepare(
            "SELECT stream_id, epoch, key_id, holder_device_id, named_by
             FROM stream_key_holders ORDER BY 1, 2, 3, 4, 5",
        )
        .unwrap();
    let migrated: Vec<Statement> = stmt
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(read, migrated);
}
