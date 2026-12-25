//! `Core`'s own tests.
//!
//! Kept as one module across the `core/` split: the suite shares `cfg`,
//! `unlock` and `vault_footprint`, so moving it whole is what keeps the test
//! diff at zero.
//! `core.rs` sat exactly at its package's size threshold before identity
//! rotation was added to it, and this is the boundary that cost nothing to
//! draw.

use super::*;
use crate::vault_lock::VaultLockError;
use parking_lot::Mutex as PLMutex;
use std::sync::Arc;
use sunrise_crypto::keys::VaultRootKey;

#[derive(Debug)]
struct FakeClock(PLMutex<u64>);
impl crate::config::Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        *self.0.lock()
    }
}

/// The randomness a vault on [`FakeClock`] is opened with.
///
/// A frozen clock gives every ULID the vault mints one timestamp, so their
/// order is the order of their random tails, which `SystemRng` changed from
/// run to run. Each config a test builds draws its own seeded stream instead,
/// seeded by its position among the configs its thread has built, so a test
/// replays exactly and two opens of one test never mint the same id.
#[derive(Debug)]
struct SeededRng(PLMutex<rand::rngs::StdRng>);

impl crate::config::Rng for SeededRng {
    fn fill_bytes(&self, dest: &mut [u8]) {
        rand_core::RngCore::fill_bytes(&mut *self.0.lock(), dest);
    }
}

thread_local! {
    static RNGS_BUILT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The next seeded [`crate::config::Rng`] of this thread; see [`SeededRng`].
fn seeded_rng() -> Arc<SeededRng> {
    let n = RNGS_BUILT.with(|c| {
        let n = c.get();
        c.set(n + 1);
        n
    });
    Arc::new(SeededRng(PLMutex::new(
        <rand::rngs::StdRng as rand_core::SeedableRng>::seed_from_u64(0x5EED_0000 + n),
    )))
}

/// A config for a vault in `dir`. Every command and delivery on this test's
/// thread then also checks that a rebuild of the log lands on the rows it
/// left (ADR-0065 §5), as the engine's own tests do.
fn cfg(dir: &std::path::Path) -> CoreConfig {
    crate::engine::check_rebuild_after_every_write();
    CoreConfig::with_clock(
        dir.to_path_buf(),
        "0.1.0+test",
        Arc::new(FakeClock(PLMutex::new(1_700_000_000_000))),
        seeded_rng(),
    )
}

fn unlock() -> Unlock {
    Unlock::DevicePaired {
        root: VaultRootKey::from_bytes([1u8; 32]),
        paired: None,
    }
}

/// Every durable trace assembling a pairing could leave: the op
/// log, the outbox, and the key rows.
fn vault_footprint(core: &Core) -> (i64, i64, i64) {
    let db = core.db.lock();
    let conn = db.conn();
    let one = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    (
        one("SELECT count(*) FROM ops"),
        one("SELECT count(*) FROM outbox"),
        one("SELECT count(*) FROM stream_keys"),
    )
}

/// **Opening a pairing screen must not change the vault** (issue #106).
///
/// The pairing export minted the account's base epochs for one
/// revision, which put `key_envelope` ops in the log and rows in the outbox
/// — fanned out to every other device — for a user who might look at a QR
/// code and close it. The epochs are now established at `Core::open`, so
/// this call reads.
///
/// The three counters are compared rather than one because the write took
/// three forms: a `stream_keys` row, an op, and an outbox entry.
#[tokio::test]
async fn assembling_a_pairing_grant_does_not_write() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();

    let before = vault_footprint(&core);
    let payload = core
        .pair_device_in_process("joiner".into(), "test".into(), [0x71; 32], [0x72; 32])
        .unwrap();
    let again = core
        .pair_device_in_process("joiner".into(), "test".into(), [0x71; 32], [0x72; 32])
        .unwrap();
    let after = vault_footprint(&core);

    assert_eq!(
        before, after,
        "assembling a pairing payload must leave the op log, the outbox and \
         the key rows exactly as it found them"
    );
    assert_eq!(payload.stream_keys, again.stream_keys);
    core.close().await.unwrap();
}

/// The other half: the payload is still *complete* without that write.
///
/// A vault that has never been written to holds no Stream keys unless
/// something mints them, and a device paired from an empty payload can read
/// no control op at all — so it cannot even learn what it is missing. That
/// is why the mint existed. It now happens at open, and this pins the
/// property the move must not lose.
#[tokio::test]
async fn a_freshly_opened_vault_already_carries_its_base_epochs() {
    use sunrise_domain::INBOX_STREAM_BYTES;

    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    let payload = core
        .pair_device_in_process("joiner".into(), "test".into(), [0x71; 32], [0x72; 32])
        .unwrap();

    assert!(
        payload.stream_keys.contains_key(&[0u8; 16]),
        "the vault-meta key must travel, or the paired device reads no \
         control op ever"
    );
    assert!(
        payload.stream_keys.contains_key(&INBOX_STREAM_BYTES),
        "the Inbox is the one stream every account has"
    );
    core.close().await.unwrap();
}

/// **A paired device starts with its sponsor's read bound** (#282).
///
/// The bound is a ratchet over what the sponsor's own folds produced, so it
/// can hold a device no fold of the ledger bounds today: retire C from A while
/// A is trusted, then retire A from B, and a replica that met the ops in that
/// order keeps C bounded while one that met `B -> A` first never bounds it. A
/// joiner that paired with nothing met every op late and was always the
/// second kind. The sponsor's rows are written straight into its table here,
/// because what is under test is the carriage and not how the sponsor earned
/// them, which `the_register_is_the_same_whichever_order_the_two_revocations_arrive`
/// covers.
#[tokio::test]
async fn a_paired_device_adopts_its_sponsors_read_bound() {
    use rusqlite::OptionalExtension as _;
    let c_id = [0xc1u8; 16];
    let dir = tempfile::tempdir().unwrap();
    let sponsor = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    sponsor
        .db
        .lock()
        .conn()
        .execute(
            "INSERT INTO device_read_bounds (device_id, first_bound_at_ms) VALUES (?, 1)",
            [&c_id[..]],
        )
        .unwrap();
    let payload = sponsor
        .pair_device_in_process("joiner".into(), "test".into(), [0x71; 32], [0x72; 32])
        .unwrap();
    assert!(
        payload.read_bounds.contains(&c_id),
        "the grant carries the sponsor's bound"
    );
    sponsor.close().await.unwrap();

    let joiner_dir = tempfile::tempdir().unwrap();
    let joiner = Core::open(
        cfg(joiner_dir.path()),
        Unlock::DevicePaired {
            root: VaultRootKey::from_bytes([2u8; 32]),
            paired: Some(Box::new(payload)),
        },
    )
    .await
    .unwrap();
    let adopted: Option<i64> = joiner
        .db
        .lock()
        .conn()
        .query_row(
            "SELECT from_sponsor FROM device_read_bounds WHERE device_id = ?",
            [&c_id[..]],
            |r| r.get(0),
        )
        .optional()
        .unwrap();
    assert_eq!(
        adopted,
        Some(1),
        "the joiner holds the sponsor's bound from its first open, marked as adopted"
    );
    joiner.close().await.unwrap();
}

/// `Core::issue_pairing_grant` is the path the CLI and the Apple apps pair
/// through, and it reads the bound itself rather than through
/// `pair_device_in_process`. A grant it issues must carry the sponsor's bound.
#[tokio::test]
async fn a_grant_core_issues_carries_the_sponsors_read_bound() {
    let c_id = [0xc2u8; 16];
    let dir = tempfile::tempdir().unwrap();
    let sponsor = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    sponsor
        .db
        .lock()
        .conn()
        .execute(
            "INSERT INTO device_read_bounds (device_id, first_bound_at_ms) VALUES (?, 1)",
            [&c_id[..]],
        )
        .unwrap();
    let offer = sponsor.export_pairing_offer().unwrap();
    let joiner = sunrise_pairing::PairingJoiner::new(
        offer,
        "joiner".into(),
        "test".into(),
        [0x73; 32],
        [0x74; 32],
    );
    let grant = sponsor.issue_pairing_grant(joiner.request()).unwrap();
    assert_eq!(
        grant.read_bounds,
        std::collections::BTreeSet::from([c_id]),
        "the grant carries exactly the sponsor's bound"
    );
    let payload = joiner.accept(grant).unwrap();
    assert!(
        payload.read_bounds.contains(&c_id),
        "the bound reaches the joiner's payload"
    );
    sponsor.close().await.unwrap();
}

/// Issue #320 end to end through `Core::open`: a device whose build did not
/// know an op's kind parked it, then upgraded, and the op is in its vault.
///
/// The joiner holds the sponsor's cert and keys, as any device in the account
/// does. The sponsor's task op is parked by `park_op` under the previous
/// `DOC_SCHEMA_V` — the row a build that could not read `TaskCreate` would
/// have written — and everything else applies normally. Reopening the vault
/// is the upgrade.
#[tokio::test]
async fn an_op_an_older_build_parked_is_materialized_when_the_vault_reopens() {
    use sunrise_domain::TaskDraft;
    let sponsor_dir = tempfile::tempdir().unwrap();
    let sponsor = Core::open(cfg(sponsor_dir.path()), unlock()).await.unwrap();
    let task = sponsor
        .submit(Command::CreateTask(TaskDraft {
            title: "written by a newer build".into(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    let payload = sponsor
        .pair_device_in_process("joiner".into(), "test".into(), [0x75; 32], [0x76; 32])
        .unwrap();
    let envelopes: Vec<(Vec<u8>, String)> = {
        let db = sponsor.db.lock();
        let mut stmt = db
            .conn()
            .prepare("SELECT envelope, inner_kind FROM ops ORDER BY rowid")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    sponsor.close().await.unwrap();

    let joiner_root = VaultRootKey::from_bytes([2u8; 32]);
    let joiner_dir = tempfile::tempdir().unwrap();
    let joiner = Core::open(
        cfg(joiner_dir.path()),
        Unlock::DevicePaired {
            root: joiner_root.clone(),
            paired: Some(Box::new(payload)),
        },
    )
    .await
    .unwrap();
    let task_rows = |core: &Core| -> i64 {
        core.db
            .lock()
            .conn()
            .query_row(
                "SELECT count(*) FROM tasks WHERE id = ?",
                [&task.bytes()[..]],
                |r| r.get(0),
            )
            .unwrap()
    };
    let parked_rows = |core: &Core| -> i64 {
        core.db
            .lock()
            .conn()
            .query_row("SELECT count(*) FROM parked_ops", [], |r| r.get(0))
            .unwrap()
    };
    for (env, kind) in &envelopes {
        // The sponsor's vault requires `core.field_ops`, so its task is a
        // create `Patch`.
        if kind == "task.create" || kind == "task.patch" {
            let op = sunrise_crypto::decode_envelope(env).unwrap();
            joiner
                .engine
                .park_op(
                    &mut joiner.db.lock(),
                    env,
                    &op,
                    "TaskCreate",
                    sunrise_cbor::version::DOC_SCHEMA_V - 1,
                )
                .unwrap();
        } else {
            // The sponsor's cert and key envelopes. Whether each one applies
            // is not the subject; that the joiner can verify the task op at
            // replay is, and the assertion below is what shows it could.
            let _ = joiner.apply_remote_all(env).await;
        }
    }
    assert_eq!(task_rows(&joiner), 0, "parked, so not materialized");
    assert_eq!(parked_rows(&joiner), 1);
    // ADR-0045 §4 "Visibility": the count crosses the read surface, by reason.
    assert_eq!(
        parked_summary(&joiner).await,
        vec![crate::ParkedOpCount {
            reason: "unknown_kind".into(),
            count: 1,
        }]
    );
    a_failing_replay_never_fails_the_open(joiner, joiner_dir.path(), &joiner_root, task).await;

    let upgraded = Core::open(
        cfg(joiner_dir.path()),
        Unlock::DevicePaired {
            root: joiner_root,
            paired: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(task_rows(&upgraded), 1, "the open replayed it");
    assert_eq!(parked_rows(&upgraded), 0, "and released the marker");
    assert!(
        parked_summary(&upgraded).await.is_empty(),
        "a reason with nothing parked has no row"
    );
    upgraded.close().await.unwrap();
}

/// `Query::ParkedOpsSummary` through `Core::query`, the path every client's
/// read takes.
async fn parked_summary(core: &Core) -> Vec<crate::ParkedOpCount> {
    match core.query(Query::ParkedOpsSummary).await.unwrap() {
        QueryResult::ParkedOps(counts) => counts,
        other => panic!("ParkedOpsSummary answered {other:?}"),
    }
}

/// A storage fault that fails the parked op's replay on every open, installed
/// in `core`'s vault and removed again before this returns. It must never
/// fail the open: the vault opens, the op stays parked under its old stamp,
/// and the next open tries it again.
async fn a_failing_replay_never_fails_the_open(
    core: Core,
    dir: &std::path::Path,
    root: &VaultRootKey,
    task: sunrise_id::EntityRef,
) {
    let exec = |core: &Core, sql: &str| core.db.lock().conn().execute_batch(sql).unwrap();
    let reopen = || {
        Core::open(
            cfg(dir),
            Unlock::DevicePaired {
                root: root.clone(),
                paired: None,
            },
        )
    };
    exec(
        &core,
        "CREATE TRIGGER fail_release BEFORE DELETE ON parked_ops
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
    );
    core.close().await.unwrap();
    for _ in 0..2 {
        let failing = reopen()
            .await
            .expect("a replay failure never fails the open");
        let (tasks, older): (i64, i64) = failing
            .db
            .lock()
            .conn()
            .query_row(
                "SELECT (SELECT count(*) FROM tasks WHERE id = ?1),
                        (SELECT count(*) FROM parked_ops WHERE parked_under_doc_schema_v = ?2)",
                rusqlite::params![
                    &task.bytes()[..],
                    i64::from(sunrise_cbor::version::DOC_SCHEMA_V - 1)
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(tasks, 0, "the replay failed, so nothing materialized");
        assert_eq!(older, 1, "not re-stamped, so the next open retries it");
        failing.close().await.unwrap();
    }
    let healed = reopen().await.unwrap();
    exec(&healed, "DROP TRIGGER fail_release;");
    healed.close().await.unwrap();
}

/// The sync driver's anti-entropy tick runs op-log compaction at most once a
/// day, under the policy the caller set, and a record that is not a snapshot
/// is refused rather than applied (ADR-0059).
#[tokio::test]
async fn the_sync_tick_compacts_at_most_once_a_day() {
    const T: u64 = 1_700_000_000_000;
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock(PLMutex::new(T)));
    let core = Core::open(
        CoreConfig::with_clock(
            dir.path().to_path_buf(),
            "0.1.0+test",
            Arc::clone(&clock) as Arc<dyn crate::config::Clock>,
            seeded_rng(),
        ),
        unlock(),
    )
    .await
    .unwrap();
    // A snapshot is due at every compaction, so the vault-meta stream's
    // snapshot is what shows whether a tick compacted.
    let policy = crate::engine::CompactionPolicy {
        retention_ms: 1,
        snapshot_every_ms: 1,
        ..Default::default()
    };
    core.set_compaction_policy(policy);
    assert_eq!(core.compaction_policy(), policy);
    let meta = || core.stream_snapshot(crate::engine::META_STREAM).unwrap();
    assert_eq!(meta(), None, "nothing has compacted yet");

    core.sync_publish_due_digests();
    let first = meta().expect("the first tick compacts and writes a snapshot");
    *clock.0.lock() = T + 1_000;
    core.sync_publish_due_digests();
    assert_eq!(meta().as_ref(), Some(&first), "not again within the day");
    *clock.0.lock() = T + COMPACT_EVERY_MS;
    core.sync_publish_due_digests();
    let next = meta().expect("a snapshot");
    assert_ne!(next, first, "the next day's tick compacts again");

    *clock.0.lock() = T + COMPACT_EVERY_MS + 1_000;
    let report = core.compact_op_log().unwrap();
    assert_eq!(report.snapshots_written, 1, "{report:?}");
    assert_ne!(
        meta(),
        Some(next),
        "a direct call compacts whatever the cadence"
    );
    assert!(matches!(
        core.apply_stream_snapshot(b"SR\x04\x00\x01junk"),
        Err(CoreError::Engine(EngineError::Invalid(why))) if why == "snapshot: not canonical CBOR"
    ));
    assert_eq!(core.stream_snapshot([0x11; 16]).unwrap(), None);
    core.close().await.unwrap();
}

/// `Core::open` rebuilds the projection when the vault holds no record of a
/// rebuild at this build's fold version, as the first open after migration
/// 0039 finds it, and only then (ADR-0065 §7). The rebuilt vault reads as it
/// did, and its version DAG is the one the live fold wrote.
#[tokio::test]
async fn open_rebuilds_the_projection_once_per_fold_version() {
    use sunrise_domain::{TaskDraft, TaskPatch};
    const MARKER: &str = "SELECT fold_v, done_at_ms FROM projection_rebuild";
    const STATE: &str = "SELECT * FROM entity_versions
         UNION ALL SELECT *, NULL, NULL, NULL, NULL, NULL FROM entity_frontier
         UNION ALL SELECT id, title, state, lww_seq, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
                          NULL, NULL, NULL FROM tasks
         ORDER BY 1, 2, 3, 4";
    let dir = tempfile::tempdir().unwrap();
    let at = |ms: u64| {
        crate::engine::check_rebuild_after_every_write();
        CoreConfig::with_clock(
            dir.path().to_path_buf(),
            "0.1.0+test",
            Arc::new(FakeClock(PLMutex::new(ms))),
            seeded_rng(),
        )
    };
    let read = |core: &Core, sql: &str| -> Vec<String> {
        let db = core.db.lock();
        let mut stmt = db.conn().prepare(sql).unwrap();
        let n = stmt.column_count();
        let rows: Vec<String> = stmt
            .query_map([], |r| {
                (0..n)
                    .map(|i| {
                        r.get::<_, rusqlite::types::Value>(i)
                            .map(|v| format!("{v:?}"))
                    })
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .map(|c| c.join(" | "))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        rows
    };
    let fold_v = crate::engine::FOLD_V;

    let core = Core::open(at(1_700_000_000_000), unlock()).await.unwrap();
    assert_eq!(
        read(&core, MARKER),
        vec![format!("Integer({fold_v}) | Integer(1700000000000)")],
        "a new vault is rebuilt, from its empty log, by its first open"
    );
    let task = core
        .submit(Command::CreateTask(TaskDraft {
            title: "kept".into(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    core.submit(Command::UpdateTask {
        id: task,
        patch: TaskPatch {
            title: Some("kept, renamed".into()),
            ..Default::default()
        },
    })
    .await
    .unwrap();
    let live = read(&core, STATE);
    core.close().await.unwrap();

    // What an open after migration 0039 finds: no versions, no record.
    {
        let db = Db::open(
            &dir.path().join("vault.db"),
            &VaultRootKey::from_bytes([1u8; 32]),
        )
        .unwrap();
        db.conn()
            .execute_batch(
                "DELETE FROM entity_versions; DELETE FROM entity_frontier;
                 DELETE FROM projection_rebuild;",
            )
            .unwrap();
    }
    let core = Core::open(at(1_700_000_005_000), unlock()).await.unwrap();
    assert_eq!(
        read(&core, MARKER),
        vec![format!("Integer({fold_v}) | Integer(1700000005000)")]
    );
    assert_eq!(
        read(&core, STATE),
        live,
        "the rebuild lands on the live fold"
    );
    core.close().await.unwrap();

    let core = Core::open(at(1_700_000_009_000), unlock()).await.unwrap();
    assert_eq!(
        read(&core, MARKER),
        vec![format!("Integer({fold_v}) | Integer(1700000005000)")],
        "an open at the same fold version does not rebuild"
    );
    core.close().await.unwrap();
}

/// `Core::open` writes both search indexes from the rows when the vault has
/// no record of them, as the first open after migration 0040 finds it, and
/// `Core::reindex_search` re-tokenizes the word index when the content
/// language changes (ADR-0052 §6).
#[tokio::test]
async fn open_builds_the_search_indexes_and_a_language_change_reindexes_them() {
    use sunrise_domain::{PrefTarget, PrefValue, TaskDraft};
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    for title in ["running shoes", "東京出張"] {
        core.submit(Command::CreateTask(TaskDraft {
            title: title.into(),
            ..Default::default()
        }))
        .await
        .unwrap();
    }
    core.close().await.unwrap();
    // What an open after migration 0040 finds: empty indexes, no record.
    {
        let db = Db::open(
            &dir.path().join("vault.db"),
            &VaultRootKey::from_bytes([1u8; 32]),
        )
        .unwrap();
        db.conn()
            .execute_batch(
                "DELETE FROM search_meta; DELETE FROM search_docs;
                 DELETE FROM search_words; DELETE FROM search_tri;
                 DELETE FROM search_terms;",
            )
            .unwrap();
    }
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    let found = |core: &Core, q: &str| {
        let db = core.db.lock();
        match core
            .engine
            .query(
                &db,
                Query::Search {
                    text: q.into(),
                    limit: 10,
                    prefix: false,
                },
            )
            .unwrap()
        {
            QueryResult::Tasks(t) => t.len(),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(found(&core, "東京"), 1, "rebuilt from the rows at open");
    assert_eq!(found(&core, "runs"), 1, "English stems");
    let step = core.reindex_search().await.unwrap();
    assert!(step.finished && step.copied == 2, "{step:?}");
    core.submit(Command::SetPreference {
        key: "search.content_language".into(),
        value: PrefValue::Text("ko".into()),
        target: PrefTarget::Vault,
    })
    .await
    .unwrap();
    let step = core.reindex_search().await.unwrap();
    assert!(step.finished, "{step:?}");
    assert_eq!(found(&core, "runs"), 0, "Korean does not stem");
    assert_eq!(found(&core, "東京"), 1);
    core.close().await.unwrap();
}

/// A rebuild at open that fails does not fail the open: the vault opens on
/// the projection it had, and the record stays unwritten for the next open.
#[tokio::test]
async fn a_failed_rebuild_never_fails_the_open() {
    use sunrise_domain::TaskDraft;
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    let task = core
        .submit(Command::CreateTask(TaskDraft {
            title: "kept".into(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    core.close().await.unwrap();
    {
        let db = Db::open(
            &dir.path().join("vault.db"),
            &VaultRootKey::from_bytes([1u8; 32]),
        )
        .unwrap();
        // A damaged op: its envelope no longer decodes, and no rebuild of
        // this log can succeed, the after-every-write check's included.
        crate::engine::stop_checking_the_rebuild();
        db.conn()
            .execute_batch(
                "DELETE FROM projection_rebuild;
                 UPDATE ops SET envelope = substr(envelope, 1, length(envelope) - 1)
                 WHERE inner_kind IN ('task.create', 'task.patch');",
            )
            .unwrap();
    }
    let damaged = CoreConfig::with_clock(
        dir.path().to_path_buf(),
        "0.1.0+test",
        Arc::new(FakeClock(PLMutex::new(1_700_000_000_000))),
        seeded_rng(),
    );
    let core = Core::open(damaged, unlock()).await.unwrap();
    let (marker, title): (i64, String) = {
        let db = core.db.lock();
        let marker = db
            .conn()
            .query_row("SELECT COUNT(*) FROM projection_rebuild", [], |r| r.get(0))
            .unwrap();
        let title = db
            .conn()
            .query_row(
                "SELECT title FROM tasks WHERE id = ?",
                [&task.bytes()[..]],
                |r| r.get(0),
            )
            .unwrap();
        (marker, title)
    };
    assert_eq!(marker, 0, "the next open tries again");
    assert_eq!(title, "kept", "the projection it had");
    core.close().await.unwrap();
}

#[tokio::test]
async fn open_and_close() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    // Sync status query is wired and works without a real engine.
    let qr = core.query(Query::SyncStatus).await.unwrap();
    assert!(matches!(qr, QueryResult::SyncStatus(_)));
    core.close().await.unwrap();
}

/// `Core::submit` classifies every command into a `DomainEvent` by an
/// explicit match with a `_ => Updated` fallback, so a new command that
/// creates or deletes something is silently reported as an *update* unless
/// its arm is added. A client driving its view off `changes()` would then
/// never learn a Block or an Attachment appeared.
#[tokio::test]
async fn create_and_delete_commands_publish_the_right_change_event() {
    use sunrise_domain::{AttachmentDraft, BlockDraft, SunriseTime, TaskDraft};

    async fn next(rx: &mut tokio::sync::broadcast::Receiver<DomainEvent>) -> DomainEvent {
        rx.recv().await.expect("an event")
    }

    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    let mut events = core.changes();

    let now = jiff::Timestamp::from_millisecond(1_700_000_000_000).unwrap();
    let hour = jiff::SignedDuration::from_hours(1);

    let task = core
        .submit(Command::CreateTask(TaskDraft {
            title: "Write the report".into(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    assert!(matches!(next(&mut events).await, DomainEvent::Created(id) if id == task));

    let block = core
        .submit(Command::CreateBlock(BlockDraft {
            stream_id: None,
            starts_at: SunriseTime::instant(now),
            ends_at: SunriseTime::instant(now + hour),
            title: Some("Deep work".into()),
            title_track_task: false,
            tasks: Vec::new(),
        }))
        .await
        .unwrap()
        .entity;
    assert!(matches!(next(&mut events).await, DomainEvent::Created(id) if id == block));

    core.submit(Command::BindTask {
        block,
        task,
        occurrence: None,
    })
    .await
    .unwrap();
    assert!(matches!(next(&mut events).await, DomainEvent::Updated(id) if id == block));

    let attachment = core
        .submit(Command::AttachFile(AttachmentDraft {
            parent: task,
            filename: "receipt.pdf".into(),
            mime_type: "application/pdf".into(),
            size_bytes: 4096,
            blob_key: [7u8; 32],
            blob_id: [9u8; 16],
            chunk_count: 1,
            content_hash: [11u8; 32],
            ciphertext_hash: [13u8; 32],
            width: None,
            height: None,
            thumbnail: None,
        }))
        .await
        .unwrap()
        .entity;
    assert!(matches!(next(&mut events).await, DomainEvent::Created(id) if id == attachment));

    core.submit(Command::DetachFile(attachment)).await.unwrap();
    assert!(matches!(next(&mut events).await, DomainEvent::Deleted(id) if id == attachment));

    core.submit(Command::DeleteBlock {
        id: block,
        scope: sunrise_domain::EditScope::All,
    })
    .await
    .unwrap();
    assert!(matches!(next(&mut events).await, DomainEvent::Deleted(id) if id == block));

    core.close().await.unwrap();
}

/// The other eight arms of the same match.
///
/// `create_and_delete_commands_publish_the_right_change_event` covers six
/// of the fourteen enumerated commands. The remaining eight were carried
/// entirely by the `_ => DomainEvent::Updated(res.entity)` fallback, which
/// is exactly the shape that absorbs a dropped arm without a compile error:
/// delete a `Command::DeleteStream(_)` from the `Deleted` list and the
/// stream's disappearance is published as an *update*, so a client driving
/// its view off `changes()` leaves the row on screen.
#[tokio::test]
async fn every_create_and_delete_command_is_classified_by_its_own_arm() {
    use sunrise_domain::{
        ContextDraft, FocusKind, RRule, RoutineCatchupPolicy, RoutineDraft, SessionLength,
        StreamDraft, TaskDraft, TaskTemplate,
    };

    async fn next(rx: &mut tokio::sync::broadcast::Receiver<DomainEvent>) -> DomainEvent {
        rx.recv().await.expect("an event")
    }

    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    let mut events = core.changes();
    let now_ms = core.now_ms();

    // ---- the four `Created` arms this test owns ----

    let stream = core
        .submit(Command::CreateStream(StreamDraft {
            name: "Ops".into(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    assert!(matches!(next(&mut events).await, DomainEvent::Created(id) if id == stream));

    let context = core
        .submit(Command::CreateContext(ContextDraft {
            name: "errand".into(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    assert!(matches!(next(&mut events).await, DomainEvent::Created(id) if id == context));

    let routine = core
        .submit(Command::CreateRoutine(RoutineDraft {
            template: TaskTemplate {
                title: "Water plants".into(),
                stream_id: None,
                contexts: Vec::new(),
                energy: None,
                priority: None,
                estimated_duration_s: None,
                body: None,
                unknown: sunrise_domain::Unknowns::new(),
            },
            rrule: RRule::parse("FREQ=DAILY").unwrap(),
            timezone: "UTC".into(),
            starts_at: jiff::Timestamp::from_millisecond(i64::try_from(now_ms).unwrap())
                .unwrap()
                .into(),
            ends_at: None,
            scheduling_constraints: Vec::new(),
            catchup_policy: RoutineCatchupPolicy::Skip,
        }))
        .await
        .unwrap()
        .entity;
    assert!(matches!(next(&mut events).await, DomainEvent::Created(id) if id == routine));

    let focus_task = core
        .submit(Command::CreateTask(TaskDraft {
            title: "Focus on this".into(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    assert!(matches!(next(&mut events).await, DomainEvent::Created(id) if id == focus_task));

    let session = core
        .submit(Command::StartFocus(crate::commands::FocusStartDraft {
            task_id: focus_task,
            kind: FocusKind::Work,
            length: SessionLength::OnePomodoro,
            energy: None,
        }))
        .await
        .unwrap()
        .entity;
    assert!(matches!(next(&mut events).await, DomainEvent::Created(id) if id == session));

    // ---- the four `Deleted` arms ----

    let task = core
        .submit(Command::CreateTask(TaskDraft {
            title: "Doomed".into(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    assert!(matches!(next(&mut events).await, DomainEvent::Created(id) if id == task));

    core.submit(Command::DeleteTask(task)).await.unwrap();
    assert!(matches!(next(&mut events).await, DomainEvent::Deleted(id) if id == task));

    core.submit(Command::DeleteRoutine(routine)).await.unwrap();
    assert!(matches!(next(&mut events).await, DomainEvent::Deleted(id) if id == routine));

    core.submit(Command::DeleteContext(context)).await.unwrap();
    assert!(matches!(next(&mut events).await, DomainEvent::Deleted(id) if id == context));

    core.submit(Command::DeleteStream {
        id: stream,
        disposition: sunrise_domain::Disposition::Detach,
    })
    .await
    .unwrap();
    assert!(matches!(next(&mut events).await, DomainEvent::Deleted(id) if id == stream));

    core.close().await.unwrap();
}

/// The three notification reads answer through `Core`, not only through the
/// engine — which is the surface both clients actually call.
#[tokio::test]
async fn the_notification_reads_answer_through_the_core() {
    use sunrise_domain::ReminderSettings;

    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    let now_ms = core.now_ms();

    assert!(matches!(
        core.query(Query::MorningSummary { now_ms }).await.unwrap(),
        QueryResult::MorningSummary(_)
    ));
    assert!(matches!(
        core.query(Query::EndOfDayPlan { now_ms }).await.unwrap(),
        QueryResult::EndOfDayPlan(_)
    ));
    assert!(matches!(
        core.query(Query::ReminderIntents {
            now_ms,
            horizon_ms: now_ms + 86_400_000,
            settings: ReminderSettings::default(),
        })
        .await
        .unwrap(),
        QueryResult::Reminders(_)
    ));

    // The catalog's reads (#347): a fresh vault's own announcement waits in
    // the outbox, it has no news, and a hard deadline is a candidate.
    let oldest = core.oldest_unacked_ms().unwrap();
    assert!(
        oldest.is_some_and(|ms| ms > 1 && ms <= now_ms),
        "the vault's first ops wait from its opening: {oldest:?}"
    );
    assert!(core.security_events().unwrap().is_empty());
    let due = sunrise_domain::SunriseTime::instant(
        jiff::Timestamp::from_millisecond(i64::try_from(now_ms).unwrap() + 3_600_000).unwrap(),
    );
    let task = core
        .submit(Command::CreateTask(sunrise_domain::TaskDraft {
            title: "File taxes".into(),
            hard_due_at: Some(due.clone()),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    let got = core.deadline_candidates().unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].task, &got[0].hard_due_at), (task, &due));
    core.shutdown().await;
    assert!(matches!(core.oldest_unacked_ms(), Err(CoreError::Closed)));
    assert!(matches!(core.security_events(), Err(CoreError::Closed)));
    assert!(matches!(core.deadline_candidates(), Err(CoreError::Closed)));
}

/// `docs/08-features/recurrence-engine.md` requires materialization on a
/// periodic timer, not only at launch. Without it a long-running client
/// stops generating occurrences once it passes the horizon computed at
/// startup — a TUI left open over a weekend simply goes quiet.
///
/// Drives it with tokio's paused clock so the test is instant and
/// deterministic: the injected `FakeClock` supplies domain time, and
/// `tokio::time::advance` fires the timer.
#[tokio::test(start_paused = true)]
async fn routine_timer_materializes_past_the_launch_horizon() {
    use sunrise_domain::routine::TaskTemplate;
    use sunrise_domain::rrule::RRule;
    use sunrise_domain::{RoutineCatchupPolicy, RoutineDraft};

    let dir = tempfile::tempdir().unwrap();
    let start_ms = 1_700_000_000_000u64;
    let clock = Arc::new(FakeClock(PLMutex::new(start_ms)));
    let cfg = CoreConfig::with_clock(
        dir.path().to_path_buf(),
        "0.1.0+test",
        clock.clone(),
        seeded_rng(),
    );
    let core = Arc::new(Core::open(cfg, unlock()).await.unwrap());

    core.submit(Command::CreateRoutine(RoutineDraft {
        template: TaskTemplate {
            title: "Water plants".into(),
            stream_id: None,
            contexts: Vec::new(),
            energy: None,
            priority: None,
            estimated_duration_s: None,
            body: None,
            unknown: sunrise_domain::Unknowns::new(),
        },
        rrule: RRule::parse("FREQ=DAILY").unwrap(),
        timezone: "UTC".into(),
        starts_at: jiff::Timestamp::from_millisecond(i64::try_from(start_ms).unwrap())
            .unwrap()
            .into(),
        ends_at: None,
        scheduling_constraints: Vec::new(),
        catchup_policy: RoutineCatchupPolicy::Skip,
    }))
    .await
    .unwrap();

    let count = |core: &Arc<Core>| {
        let db = core.db.lock();
        db.conn()
            .query_row("SELECT COUNT(*) FROM tasks WHERE deleted = 0", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
    };
    let at_launch = count(&core);
    assert!(
        at_launch > 0,
        "creating a routine must materialize a horizon"
    );

    core.start_routine_timer(Duration::from_secs(60)).unwrap();

    // Move domain time well past the launch horizon, then let the timer run.
    *clock.0.lock() = start_ms + 90 * 24 * 60 * 60 * 1000;
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::task::yield_now().await;
    for _ in 0..50 {
        if count(&core) > at_launch {
            break;
        }
        tokio::time::advance(Duration::from_secs(61)).await;
        tokio::task::yield_now().await;
    }

    assert!(
        count(&core) > at_launch,
        "the periodic timer must extend the horizon; had {at_launch}, still {} after ticks",
        count(&core)
    );
    core.shutdown().await;
}

/// A capture reads the clock through the whole range: in the last second of
/// year 9999 "today" is that day, not 1970 (#1280).
#[tokio::test]
async fn capture_reads_the_last_second_of_the_range() {
    const LAST: u64 = 253_402_207_200_500;
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock(PLMutex::new(LAST)));
    let core = Core::open(
        CoreConfig::with_clock(
            dir.path().to_path_buf(),
            "0.1.0+test",
            clock as Arc<dyn crate::config::Clock>,
            seeded_rng(),
        ),
        unlock(),
    )
    .await
    .unwrap();
    let tz = jiff::tz::TimeZone::UTC;
    let c = core.capture("Ship it ^today", &tz).await.unwrap();
    let planned = c.draft.planned_at.expect("today resolves");
    assert_eq!(planned.day_in(&tz), Some(jiff::civil::date(9999, 12, 30)));
}

/// A zone report reads "now" through the whole range: at the last second of
/// year 9999 two zones that differ in 1970 but agree in 9999 are the same
/// zone. Read at the epoch instead (the old fallback), they would differ and
/// `changed` would be true (#1280).
#[tokio::test]
async fn zone_report_compares_the_zones_at_the_last_second_of_the_range() {
    const LAST: u64 = 253_402_207_200_500;
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock(PLMutex::new(LAST)));
    let core = Core::open(
        CoreConfig::with_clock(
            dir.path().to_path_buf(),
            "0.1.0+test",
            clock as Arc<dyn crate::config::Clock>,
            seeded_rng(),
        ),
        unlock(),
    )
    .await
    .unwrap();
    core.on_time_zone_changed("America/Indiana/Indianapolis")
        .unwrap();
    let report = core.on_time_zone_changed("America/New_York").unwrap();
    assert_eq!(report.previous, "America/Indiana/Indianapolis");
    assert!(
        !report.changed,
        "Indianapolis and New York agree in 9999, though not in 1970"
    );
    core.shutdown().await;
}

/// `Core::capture` must resolve `#stream` against the vault's real streams,
/// which is the whole reason it exists rather than callers invoking the
/// domain parser directly.
#[tokio::test]
async fn capture_resolves_streams_from_the_vault() {
    use sunrise_domain::capture::Unresolved;
    use sunrise_domain::StreamDraft;

    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    let created = core
        .submit(Command::CreateStream(StreamDraft {
            name: "travel".into(),
            ..Default::default()
        }))
        .await
        .unwrap();
    let stream_id = created.entity;

    let tz = jiff::tz::TimeZone::UTC;
    let c = core
        .capture("Renew passport #travel !2", &tz)
        .await
        .unwrap();
    assert_eq!(c.draft.title, "Renew passport");
    assert_eq!(c.draft.stream_id, Some(stream_id));
    assert_eq!(c.draft.priority, Some(2));
    assert!(c.unresolved.is_empty(), "{:?}", c.unresolved);

    // The parsed draft must be directly submittable — the point of the API.
    core.submit(Command::CreateTask(c.draft)).await.unwrap();

    // An unknown stream is reported, not silently dropped.
    let c2 = core.capture("Something #nope", &tz).await.unwrap();
    assert_eq!(c2.draft.stream_id, None);
    assert!(matches!(
        c2.unresolved.as_slice(),
        [Unresolved::UnknownStream(_)]
    ));

    // `#inbox` still resolves, to no stream (ADR-0046), and is not left in
    // the title as an unknown stream.
    let c3 = core.capture("Triage me #inbox", &tz).await.unwrap();
    assert_eq!(c3.draft.stream_id, None);
    assert_eq!(c3.draft.title, "Triage me");
    assert!(c3.unresolved.is_empty(), "{:?}", c3.unresolved);

    core.close().await.unwrap();
}

/// `Core::capture_aside` is `capture` with the stream dropped
/// (`docs/08-features/focus-mode.md` §Capture-aside): a `#stream` that
/// resolves is consumed from the title as `capture` consumes it, but the
/// draft lands in the Inbox; its context and priority are kept.
#[tokio::test]
async fn capture_aside_drops_the_stream_and_keeps_the_rest() {
    use sunrise_domain::{ContextDraft, StreamDraft};

    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    let travel = core
        .submit(Command::CreateStream(StreamDraft {
            name: "travel".into(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    let errands = core
        .submit(Command::CreateContext(ContextDraft {
            name: "errands".into(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    let tz = jiff::tz::TimeZone::UTC;
    let line = "Renew passport #travel @errands !2";

    let plain = core.capture(line, &tz).await.unwrap();
    assert_eq!(plain.draft.stream_id, Some(travel), "capture files it");
    let aside = core.capture_aside(line, &tz).await.unwrap();
    assert_eq!(aside.draft.stream_id, None, "an aside lands in the Inbox");
    assert_eq!(aside.draft.title, plain.draft.title);
    assert_eq!(aside.draft.title, "Renew passport");
    assert_eq!(aside.draft.contexts, vec![errands]);
    assert_eq!(aside.draft.priority, Some(2));
    assert_eq!(aside.unresolved, plain.unresolved);
    assert!(aside.unresolved.is_empty(), "{:?}", aside.unresolved);

    // Committed, it is an Inbox task.
    let task = core
        .submit(Command::CreateTask(aside.draft))
        .await
        .unwrap()
        .entity;
    match core.query(Query::EntityById(task)).await.unwrap() {
        QueryResult::Task(t) => assert_eq!(t.stream_id, None),
        other => panic!("expected Task, got {other:?}"),
    }

    core.close().await.unwrap();
}

/// `@context` must resolve end to end: create a Context, capture a line
/// mentioning it, submit the draft, and find the task carrying it.
#[tokio::test]
async fn capture_resolves_contexts_from_the_vault() {
    use sunrise_domain::capture::Unresolved;
    use sunrise_domain::{ContextDraft, ContextPatch};

    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    let tz = jiff::tz::TimeZone::UTC;

    // Before the Context exists, `@errands` is reported, not guessed at,
    // and its text survives in the title.
    let miss = core.capture("Buy milk @errands", &tz).await.unwrap();
    assert!(miss.draft.contexts.is_empty());
    assert_eq!(miss.draft.title, "Buy milk @errands");
    assert!(matches!(
        miss.unresolved.as_slice(),
        [Unresolved::UnknownContext(n)] if n == "errands"
    ));

    let ctx = core
        .submit(Command::CreateContext(ContextDraft {
            name: "errands".into(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;

    let c = core.capture("Buy milk @errands !2", &tz).await.unwrap();
    assert_eq!(c.draft.title, "Buy milk");
    assert_eq!(c.draft.contexts, vec![ctx]);
    assert!(c.unresolved.is_empty(), "{:?}", c.unresolved);

    // The parsed draft is directly submittable, and the task keeps the tag.
    let task = core
        .submit(Command::CreateTask(c.draft))
        .await
        .unwrap()
        .entity;
    match core.query(Query::EntityById(task)).await.unwrap() {
        QueryResult::Task(t) => {
            assert!(t.contexts.contains(&ctx), "the task carries @errands");
        }
        other => panic!("expected Task, got {other:?}"),
    }

    // Archiving takes it back out of capture resolution.
    core.submit(Command::UpdateContext {
        id: ctx,
        patch: ContextPatch {
            archived: Some(true),
            ..Default::default()
        },
    })
    .await
    .unwrap();
    let after = core.capture("Buy bread @errands", &tz).await.unwrap();
    assert!(after.draft.contexts.is_empty());
    assert!(matches!(
        after.unresolved.as_slice(),
        [Unresolved::UnknownContext(_)]
    ));

    core.close().await.unwrap();
}

/// Starting the timer twice must not spawn two tasks.
#[tokio::test(start_paused = true)]
async fn routine_timer_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let core = Arc::new(Core::open(cfg(dir.path()), unlock()).await.unwrap());
    core.start_routine_timer(Duration::from_secs(60)).unwrap();
    core.start_routine_timer(Duration::from_secs(60)).unwrap();
    assert!(core.routine_handle.lock().is_some());
    core.shutdown().await;
    assert!(
        core.routine_handle.lock().is_none(),
        "shutdown must reap the timer task, not leak it"
    );
}

#[tokio::test]
async fn identity_persists_and_outbox_hydrates_across_reopen() {
    use sunrise_domain::TaskDraft;
    let dir = tempfile::tempdir().unwrap();

    let device_id_first;
    let pending_before_close;
    {
        let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
        // Not zero: opening a vault mints the account's base epochs,
        // publishes this device's certificate, and queues the
        // identity-sealed copies of those first Stream keys like any other
        // op.
        let announced = core.sync_pending().unwrap();
        assert!(announced > 0, "the vault announces itself at open");
        core.submit(Command::CreateTask(TaskDraft {
            title: "persisted".into(),
            ..Default::default()
        }))
        .await
        .unwrap();
        pending_before_close = core.sync_pending().unwrap();
        device_id_first = match core.query(Query::SyncStatus).await.unwrap() {
            QueryResult::SyncStatus(s) => {
                // Two more: the task, and the `VaultRequires` of
                // `core.field_ops` its write makes first, as the vault's
                // first entity write with no device lacking the feature
                // (ADR-0065 §7). No key envelope: the Inbox's key is minted
                // at open along with the vault-meta one, so the first task
                // in it finds a key already there. It was one more while the
                // Inbox epoch was minted lazily by whatever first wrote to
                // that stream.
                assert_eq!(
                    u64::from(s.outbox_pending),
                    announced + 2,
                    "only the task and the vault's requirement are newly pending"
                );
                // Read the device id straight from the vault for comparison.
                let db = core.db.lock();
                db.conn()
                    .query_row(
                        "SELECT device_id FROM local_identity WHERE id = 1",
                        [],
                        |r| r.get::<_, Vec<u8>>(0),
                    )
                    .unwrap()
            }
            _ => panic!("expected sync status"),
        };
        core.close().await.unwrap();
    }

    // Reopen: the same device identity loads, and the unacked outbox row
    // hydrates from disk.
    let core2 = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    let device_id_second = {
        let db = core2.db.lock();
        db.conn()
            .query_row(
                "SELECT device_id FROM local_identity WHERE id = 1",
                [],
                |r| r.get::<_, Vec<u8>>(0),
            )
            .unwrap()
    };
    assert_eq!(
        device_id_first, device_id_second,
        "same device id on reopen"
    );
    match core2.query(Query::SyncStatus).await.unwrap() {
        // The outbox hydrates from the DB, so the reopened vault sees
        // exactly what the first one left pending — announcement, key
        // envelope and task alike. The reopen itself adds nothing: the
        // certificate is published once per vault, not once per open.
        QueryResult::SyncStatus(s) => {
            assert_eq!(u64::from(s.outbox_pending), pending_before_close);
        }
        _ => panic!("expected sync status"),
    }
    core2.close().await.unwrap();
}

#[tokio::test]
async fn second_open_blocked_by_vault_lock() {
    let dir = tempfile::tempdir().unwrap();
    let _core1 = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    let res = Core::open(cfg(dir.path()), unlock()).await;
    assert!(matches!(
        res,
        Err(CoreError::VaultLock(VaultLockError::AlreadyHeld { .. }))
    ));
}

/// Every writing and reading entry point refuses once the core is closed.
///
/// `CoreError::Closed` had no assertion anywhere, for all three of its
/// guards. This test called nothing at all and asserted nothing: it opened
/// a core, closed it, opened a second one and dropped it, with a comment
/// explaining that `close(&mut self)` consumed `self` so there was no way
/// to call anything on a closed handle. `Core::shutdown(&self)` is that
/// way — it is the shutdown path `Arc<Core>` needs and sets the same mark
/// — so the branch is reachable and asserted rather than documented.
///
/// `apply_remote_all` is handed garbage bytes deliberately: the guard has
/// to run *before* the envelope is decoded, or a closed core would still
/// report a parse error for work it should have refused outright.
#[tokio::test]
async fn every_entry_point_refuses_after_shutdown() {
    use sunrise_domain::TaskDraft;

    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();

    // The same calls succeed while the core is open, so the errors below
    // are the closed mark and not a broken fixture.
    core.submit(Command::CreateTask(TaskDraft {
        title: "before".into(),
        ..Default::default()
    }))
    .await
    .unwrap();
    core.query(Query::Inbox).await.unwrap();

    core.shutdown().await;

    assert!(matches!(
        core.submit(Command::CreateTask(TaskDraft {
            title: "after".into(),
            ..Default::default()
        }))
        .await,
        Err(CoreError::Closed)
    ));
    assert!(matches!(
        core.query(Query::Inbox).await,
        Err(CoreError::Closed)
    ));
    assert!(matches!(
        core.apply_remote_all(b"not an envelope").await,
        Err(CoreError::Closed)
    ));

    // Idempotent, per `shutdown`'s contract.
    core.shutdown().await;
    assert!(matches!(
        core.query(Query::Inbox).await,
        Err(CoreError::Closed)
    ));
}

/// Both observer channels actually deliver.
///
/// This subscribed to `changes()` and `sync_status()` and dropped both
/// receivers, so it held whether `broadcast::Sender::subscribe` returns
/// and nothing else: a `submit` that published no event, or a status
/// change that reached no subscriber, passed it. A client driving its view
/// off these two channels is the only consumer either one has.
#[tokio::test]
async fn both_observer_channels_deliver_to_their_subscribers() {
    use sunrise_domain::TaskDraft;
    use sunrise_sync::SyncState;

    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    let mut changes = core.changes();
    let mut status = core.sync_status();

    let task = core
        .submit(Command::CreateTask(TaskDraft {
            title: "observed".into(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    // Bounded, so a channel that publishes nothing fails the test rather
    // than hanging the suite.
    let wait = std::time::Duration::from_secs(5);
    let event = tokio::time::timeout(wait, changes.recv())
        .await
        .expect("submit published a change event")
        .expect("a change event");
    assert!(matches!(event, DomainEvent::Created(id) if id == task));

    core.sync_shared.set_state(SyncState::CatchingUp);
    let snapshot = tokio::time::timeout(wait, status.recv())
        .await
        .expect("a state change published a status event")
        .expect("a status event");
    assert_eq!(snapshot.state, SyncState::CatchingUp);
    // Pinned as it behaves today, not as it reads: the depth in a
    // broadcast snapshot is whatever `SyncShared` was last told, and only
    // the sync driver ever calls `set_pending`. With no driver running it
    // is still the count taken at `Core::open`, so it does NOT include the
    // submit above — while `Query::SyncStatus` reads the outbox directly
    // and does. The two disagree by exactly the rows submitted since open.
    let from_query = match core.query(Query::SyncStatus).await.unwrap() {
        QueryResult::SyncStatus(s) => s,
        other => panic!("expected SyncStatus, got {other:?}"),
    };
    assert_eq!(
        u64::from(from_query.outbox_pending),
        core.sync_pending().unwrap(),
        "the query path reads outbox depth from the database"
    );
    // Two rows: the task, and the vault's requirement of `core.field_ops`
    // that its write, the vault's first, makes (ADR-0065 §7).
    assert_eq!(
        u64::from(snapshot.outbox_pending) + 2,
        u64::from(from_query.outbox_pending),
        "and the broadcast snapshot is behind it by the one submit, because \
         nothing off the driver path republishes the depth"
    );

    core.close().await.unwrap();
}

/// `docs/10-cross-cutting/time.md` §7: the one entry point a client reports
/// the OS zone through. It moves the reader's zone, writes nothing, counts
/// the open tasks whose time moved, tells subscribers to re-read, and asks
/// for a notification only when the preference is on.
#[tokio::test]
async fn reporting_a_time_zone_moves_the_readers_zone_and_writes_nothing() {
    use sunrise_domain::{PrefTarget, PrefValue, SunriseTime, TaskDraft};

    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    let day = jiff::civil::date(2023, 11, 15);
    for (title, at) in [
        ("floats", SunriseTime::floating(day.at(9, 0, 0, 0))),
        (
            "pinned",
            SunriseTime::zoned(day.at(9, 0, 0, 0), "Europe/Berlin"),
        ),
    ] {
        core.submit(Command::CreateTask(TaskDraft {
            title: title.into(),
            planned_at: Some(at),
            ..Default::default()
        }))
        .await
        .unwrap();
    }
    let mut events = core.changes();
    let before = vault_footprint(&core);

    let moved = core.on_time_zone_changed("Asia/Kolkata").unwrap();
    assert_eq!(moved.previous, "UTC");
    assert_eq!(moved.zone, "Asia/Kolkata");
    assert!(moved.changed);
    assert_eq!(moved.affected_tasks, 1, "only the floating task moves");
    assert!(
        !moved.notify,
        "the notification preference is off by default"
    );
    assert!(matches!(
        events.try_recv(),
        Ok(DomainEvent::TimeZoneChanged { zone }) if zone == "Asia/Kolkata"
    ));
    assert_eq!(
        vault_footprint(&core),
        before,
        "a zone change is not an edit"
    );

    // The same zone again, as every foreground reports it: nothing happens.
    let same = core.on_time_zone_changed("Asia/Kolkata").unwrap();
    assert!(!same.changed);
    assert_eq!(same.affected_tasks, 0);
    assert!(matches!(
        events.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));

    // The same zone under an alias is no change either: no event, nothing
    // counted, so no spurious notification.
    let alias = core.on_time_zone_changed("Asia/Calcutta").unwrap();
    assert_eq!(alias.previous, "Asia/Kolkata");
    assert!(!alias.changed);
    assert_eq!(alias.affected_tasks, 0);
    assert!(matches!(
        events.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
    core.on_time_zone_changed("Asia/Kolkata").unwrap();

    // A name the tzdb does not know is refused, with a typed error, and
    // changes nothing: the reader's zone stays Kolkata, never UTC.
    assert!(matches!(
        core.on_time_zone_changed("Mars/Olympus"),
        Err(CoreError::UnknownTimeZone { zone }) if zone == "Mars/Olympus"
    ));
    assert!(!core.zone_unknown());
    assert_eq!(
        core.on_time_zone_changed("Asia/Kolkata").unwrap().previous,
        "Asia/Kolkata"
    );

    core.submit(Command::SetPreference {
        key: "notifications.timezone_changed.enabled".into(),
        value: PrefValue::Bool(true),
        target: PrefTarget::Device,
    })
    .await
    .unwrap();
    let back = core.on_time_zone_changed("UTC").unwrap();
    assert!(back.changed);
    assert!(back.notify);

    core.close().await.unwrap();
}

/// #333: a zone change re-evaluates the hard scheduling constraints of the
/// open planned tasks in the new zone and flags the ones that now break one,
/// without moving or rewriting anything. A floating plan inside a window
/// that wraps midnight holds in every zone; an instant plan that held in UTC
/// falls outside it in Kolkata, and holds again once the reader is back.
#[tokio::test]
async fn a_zone_change_flags_open_plans_that_now_break_a_hard_window() {
    use sunrise_domain::{
        ConstraintSeverity, ScheduleConstraint, SunriseTime, TaskDraft, TaskPatch, TaskState,
        TimeOfDayRange, WeekdaySet,
    };

    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    // 22:00–02:00, wrapping midnight.
    let night = ScheduleConstraint {
        time_of_day: Some(TimeOfDayRange::new(
            jiff::civil::time(22, 0, 0, 0),
            jiff::civil::time(2, 0, 0, 0),
        )),
        days_of_week: WeekdaySet::new(),
        date_range: None,
        at_place: Vec::new(),
        severity: ConstraintSeverity::Hard,
        unknown: sunrise_domain::Unknowns::new(),
    };
    let late = jiff::civil::date(2023, 11, 15).at(23, 0, 0, 0);
    let instant = SunriseTime::instant(jiff::tz::TimeZone::UTC.to_zoned(late).unwrap().timestamp());
    let mut ids = Vec::new();
    for (title, at) in [
        ("floats", SunriseTime::floating(late)),
        ("pinned", instant.clone()),
        ("finished", instant),
    ] {
        let id = core
            .submit(Command::CreateTask(TaskDraft {
                title: title.into(),
                planned_at: Some(at),
                scheduling_constraints: vec![night.clone()],
                ..Default::default()
            }))
            .await
            .unwrap()
            .entity;
        ids.push(id);
    }
    core.submit(Command::UpdateTask {
        id: ids[2],
        patch: TaskPatch {
            state: Some(TaskState::Done),
            ..Default::default()
        },
    })
    .await
    .unwrap();
    let before = vault_footprint(&core);

    // 23:00 UTC is 04:30 the next morning in Kolkata.
    let abroad = core.on_time_zone_changed("Asia/Kolkata").unwrap();
    assert!(abroad.changed);
    assert_eq!(
        abroad.hard_violations,
        vec![ids[1]],
        "only the open instant plan breaks the window; a done task is not flagged"
    );
    assert_eq!(vault_footprint(&core), before, "flagged, never moved");

    let home = core.on_time_zone_changed("UTC").unwrap();
    assert!(home.changed);
    assert!(home.hard_violations.is_empty(), "{home:?}");

    core.close().await.unwrap();
}

/// The first report of the zone the injected clock already names, under
/// another spelling, is no change: a vault open must not count as a zone
/// change, nor ask for a notification, on every launch.
#[tokio::test]
async fn the_first_report_of_the_clocks_zone_under_another_name_is_no_change() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    let mut events = core.changes();
    let first = core.on_time_zone_changed("Etc/UTC").unwrap();
    assert_eq!(first.previous, "UTC");
    assert!(!first.changed);
    assert!(!first.notify);
    assert!(matches!(
        events.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
    core.close().await.unwrap();
}

/// Every public storage method after `Core::close`.
#[cfg(test)]
mod closed;

/// The build and the clock an open hands storage for its migration history.
#[cfg(test)]
mod history;

/// Presence at a Place, which reaches no storage at all.
#[cfg(test)]
mod place;

/// The planner's preview cache (#343).
#[cfg(test)]
mod planner;

/// Naming this device, and renaming it (#1383).
#[cfg(test)]
mod rename;

/// The first open after a restore: parked ops, a failed replay, damage.
#[cfg(test)]
mod restored;

/// Searches on a connection of their own, beside the writes (#1492).
#[cfg(test)]
mod search_reader;

/// Vault snapshots: daily, manual, verified, viewed and restored.
#[cfg(test)]
mod snapshots;

/// Sharing a Stream with another account, and opening what it sent.
#[cfg(test)]
mod share;

/// Reading a shared Stream as its recipient (ADR-0076).
#[cfg(test)]
mod shared_read;

/// Applying a shared Stream in a replica of the recipient's own (ADR-0076
/// §3 and §4).
#[cfg(test)]
mod shared_replica;
