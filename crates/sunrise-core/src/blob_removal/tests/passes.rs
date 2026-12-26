//! What a pass over removed files costs, what a wrong clock does to one, and
//! what this device tells the relay and when.

use super::*;
use parking_lot::Mutex;
use rusqlite::trace::{TraceEvent, TraceEventCodes};
use rusqlite::StatementStatus;
use std::collections::BTreeMap;

/// A vault of `n` more attachments, which nobody removed.
fn fill(f: &Fixture, n: usize) {
    f.core
        .db()
        .conn()
        .execute_batch(&format!(
            "CREATE TEMP TABLE more AS SELECT a.* FROM attachments a,
                 (WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {n})
                  SELECT i FROM n) LIMIT {n};
             UPDATE more SET id = randomblob(16), blob_id = randomblob(16),
                             parent_id = randomblob(16);
             INSERT INTO attachments SELECT * FROM more;
             DROP TABLE more;"
        ))
        .unwrap();
}

/// What SQLite did: each statement that ran, how often, and how many rows it
/// stepped over in full scans.
#[derive(Default)]
struct Work {
    ran: BTreeMap<String, usize>,
    scanned: BTreeMap<String, i32>,
}

impl Work {
    fn statements(&self) -> usize {
        self.ran.values().sum()
    }

    /// The statements that read more than `rows` rows looking for some.
    fn scans(&self, rows: i32) -> Vec<&String> {
        let over = self.scanned.iter().filter(|(_, n)| **n > rows);
        over.map(|(sql, _)| sql).collect()
    }
}

/// Watch every statement of `core` from here on. The lock is held for one
/// statement or a few, so what runs is what each hold of it costs.
fn watch(core: &Core) -> Arc<Mutex<Work>> {
    let work = Arc::new(Mutex::new(Work::default()));
    let seen = work.clone();
    core.db()
        .conn_mut()
        .trace_v2(
            TraceEventCodes::SQLITE_TRACE_PROFILE,
            Some(move |e: TraceEvent<'_>| {
                if let TraceEvent::Profile(stmt, _) = e {
                    let sql = stmt.sql().into_owned();
                    let scanned = stmt.get_status(StatementStatus::FullscanStep);
                    let mut seen = seen.lock();
                    *seen.ran.entry(sql.clone()).or_default() += 1;
                    let most = seen.scanned.entry(sql).or_default();
                    *most = scanned.max(*most);
                }
            }),
        )
        .unwrap();
    work
}

/// Every frame that arrives starts a pass. With 5,000 attachments and nothing
/// removed or restored since the last one, it runs one statement.
#[tokio::test]
async fn a_pass_with_nothing_new_reads_no_attachment() {
    let mut f = Fixture::new().await;
    f.submit(Command::DetachFile(f.att.id)).await;
    fill(&f, 5_000);
    f.core.sync_mark_acked(&all_unsent(&f.core)).unwrap();
    f.pass_after(0).await;

    let work = watch(&f.core);
    for _ in 0..20 {
        crate::blob_removal::settle_removals(&f.core, &mut f.relay)
            .await
            .unwrap();
    }
    let work = std::mem::take(&mut *work.lock());
    assert_eq!(work.statements(), 20, "{:?}", work.ran);
    assert!(work.scans(1).is_empty(), "{:?}", work.scans(1));
}

/// A write that has nothing to do with a file leaves the next pass as cheap;
/// one that removes a file costs what that one file does.
#[tokio::test]
async fn a_pass_looks_only_at_what_changed() {
    let mut f = Fixture::new().await;
    let other = f
        .core
        .attach_file(f.task, "b.pdf".into(), "application/pdf".into(), b"other")
        .await
        .unwrap();
    fill(&f, 5_000);
    f.core.sync_mark_acked(&all_unsent(&f.core)).unwrap();
    f.pass_after(0).await;
    a_task(&f.core).await;

    let work = watch(&f.core);
    crate::blob_removal::settle_removals(&f.core, &mut f.relay)
        .await
        .unwrap();
    let spent = std::mem::take(&mut *work.lock());
    assert_eq!(spent.statements(), 1, "{:?}", spent.ran);

    f.submit(Command::DetachFile(other.id)).await;
    std::mem::take(&mut *work.lock());
    crate::blob_removal::settle_removals(&f.core, &mut f.relay)
        .await
        .unwrap();
    let work = std::mem::take(&mut *work.lock());
    assert_eq!(f.relay.deletes.len(), 1);
    assert!(work.statements() < 40, "{:?}", work.ran);
    // The two lists of what is removed and noted hold one row or two each.
    assert!(work.scans(2).is_empty(), "{:?}", work.scans(2));
}

/// A task with 5,000 files goes: no hold of the lock looks at more than a few
/// of them, and every one is seen to in the end.
#[tokio::test]
async fn thousands_removed_at_once_are_seen_to_a_few_at_a_time() {
    let mut f = Fixture::new().await;
    fill(&f, 5_000);
    f.core
        .db()
        .conn()
        .execute(
            "UPDATE attachments SET parent_id = ?",
            [&f.task.bytes()[..]],
        )
        .unwrap();
    f.submit(Command::DeleteTask(f.task)).await;
    let work = watch(&f.core);
    let mut looks = 0;
    while f.core.look_at_changed_blobs().unwrap() {
        looks += 1;
        let work = std::mem::take(&mut *work.lock());
        assert!(
            work.statements() <= 8 * AT_ONCE,
            "{} statements",
            work.statements()
        );
        // The list itself is read in the order of its key, never through.
        assert!(work.scans(64).is_empty(), "{:?}", work.scans(64));
    }
    assert_eq!(looks, 5_001 / AT_ONCE);
    assert_eq!(f.removals(), 5_001);
    f.pass_after(0).await;
    // The copies made above all name one blob of the relay's.
    assert_eq!(f.relay.deletes.len(), 5_001);
}

fn all_unsent(core: &Core) -> Vec<[u8; 16]> {
    let streams = core
        .sync_outbox_grouped(&std::collections::HashSet::new())
        .unwrap();
    let ops = streams.into_iter().flat_map(|(_, ops)| ops);
    ops.map(|(id, _)| id).collect()
}

/// Every launch finds a clock that is wrong, and each is put right before the
/// next. Together they witness no time at all, on a vault that erases on its
/// own word and in what one tells a relay.
#[tokio::test]
async fn clocks_that_are_wrong_again_and_again_erase_nothing() {
    for (paired, wrong_by) in [
        (false, 3_650 * DAY.cast_signed()),
        (true, 3_650 * DAY.cast_signed()),
        (false, -3_650 * DAY.cast_signed()),
        (true, -3_650 * DAY.cast_signed()),
        (false, DAY.cast_signed() / 2),
        (true, DAY.cast_signed() / 2),
    ] {
        let mut f = Fixture::new().await;
        if paired {
            f.pair_another();
        }
        f.submit(Command::DetachFile(f.att.id)).await;
        f = f.relaunch_after(0).await;
        let right = f.clock.now_ms();
        for _ in 0..80 {
            f.clock.set(right.checked_add_signed(wrong_by).unwrap());
            f = f.relaunch_after(0).await;
            assert!(f.local(), "wrong by {wrong_by}");
            f.clock.set(right);
            f = f.relaunch_after(0).await;
            assert!(f.local(), "wrong by {wrong_by}");
        }
        f.core.pretend_sync_state(SyncState::Live);
        f.pass_after(0).await;
        let said = f.relay.deletes[0].1;
        assert!(!said.period_over, "wrong by {wrong_by}");
        // At most the day one look can add, which the margin takes off again.
        assert_eq!(said.removed_for_ms, 0, "wrong by {wrong_by}");
        f.pass_after(28).await;
        assert!(f.local() && f.on_relay(), "wrong by {wrong_by}");
    }
}

/// The word that every restore is told is not given while one is not: neither
/// with an op in the outbox nor with a blob the relay was not asked for.
#[tokio::test]
async fn a_device_says_it_told_only_once_it_has() {
    let mut f = Fixture::new().await;
    // The attach itself is still to send.
    f.pass_after(0).await;
    assert!(f.relay.told.is_empty(), "{:?}", f.relay.told);

    f.core.sync_mark_acked(&all_unsent(&f.core)).unwrap();
    f.pass_after(0).await;
    let now = f.clock.now_ms();
    assert_eq!(f.relay.told, [None, Some(now)]);

    // Told, and not again at every pass.
    let told = f.relay.told.len();
    f.pass_after(0).await;
    assert_eq!(f.relay.told.len(), told);

    f.submit(Command::DeleteTask(f.task)).await;
    f.submit(Command::Restore(f.task)).await;
    f.core.sync_mark_acked(&all_unsent(&f.core)).unwrap();
    f.relay.told.clear();
    f.relay.drop_restores = true;
    f.clock.advance(DAY);
    up_pass(&f.core, &mut f.relay).await.unwrap();
    assert!(f.relay.told.is_empty());
    f.relay.drop_restores = false;
    f.pass_after(0).await;
    assert_eq!(f.relay.restores, [f.relay_id()]);
    assert_eq!(f.relay.told, [None, Some(f.clock.now_ms())]);
}

/// A relay that does not know what it is told keeps every file, and the sync
/// status says so until it does.
#[tokio::test]
async fn a_relay_too_old_to_erase_is_said_in_the_sync_status() {
    let mut f = Fixture::new().await;
    f.core.sync_mark_acked(&all_unsent(&f.core)).unwrap();
    assert!(!keeps_files(&f.core).await);
    f.relay.too_old = true;
    f.pass_after(1).await;
    assert!(keeps_files(&f.core).await);
    f.relay.too_old = false;
    f.pass_after(1).await;
    assert!(!keeps_files(&f.core).await);
}

async fn keeps_files(core: &Core) -> bool {
    match core.query(crate::Query::SyncStatus).await.unwrap() {
        crate::QueryResult::SyncStatus(s) => s.relay_keeps_files,
        other => panic!("{other:?}"),
    }
}

/// An op this device holds back may be the restore, so it lets nothing go.
#[tokio::test]
async fn a_device_that_is_behind_lets_nothing_go() {
    let mut f = Fixture::new().await;
    f.submit(Command::DetachFile(f.att.id)).await;
    f.core.sync_live().mark_needs_update([7; 16], None);
    f.core.pretend_sync_state(SyncState::Live);
    f.pass_after(0).await;
    assert!(f.relay.deletes.is_empty());
    f.core.sync_live().clear_needs_update(&[7; 16]);
    f.pass_after(0).await;
    assert_eq!(f.relay.deletes.len(), 1);
}
