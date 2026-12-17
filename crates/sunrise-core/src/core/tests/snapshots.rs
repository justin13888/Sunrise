//! Vault snapshots through `Core`: the automatic daily one, a manual one,
//! verifying, the read-only view and putting one back
//! (`docs/04-storage/snapshots.md`).

use super::*;
use sunrise_domain::TaskDraft;
use sunrise_storage::SnapshotKind;

const T0: u64 = 1_700_000_000_000;
const HOUR: u64 = 60 * 60 * 1000;

/// A config whose clock the test moves.
fn cfg_at(dir: &std::path::Path, clock: &Arc<FakeClock>) -> CoreConfig {
    crate::engine::check_rebuild_after_every_write();
    CoreConfig::with_clock(dir.to_path_buf(), "0.1.0+test", clock.clone(), seeded_rng())
        .with_build_commit("feedbeef")
}

async fn task_titled(core: &Core, title: &str) -> sunrise_id::EntityRef {
    core.submit(Command::CreateTask(TaskDraft {
        title: title.into(),
        ..Default::default()
    }))
    .await
    .unwrap()
    .entity
}

fn kinds(dir: &std::path::Path) -> Vec<SnapshotKind> {
    Core::list_snapshots(dir)
        .into_iter()
        .map(|s| s.meta.kind)
        .collect()
}

/// The open takes a daily snapshot when none is a day old, and the sync
/// driver's tick takes the next once a day has passed, before compaction.
#[tokio::test]
async fn a_daily_snapshot_is_taken_at_open_and_then_once_a_day() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock(PLMutex::new(T0)));
    let core = Core::open(cfg_at(dir.path(), &clock), unlock())
        .await
        .unwrap();
    assert_eq!(kinds(dir.path()), [SnapshotKind::Daily]);
    let first = &core.snapshots()[0];
    assert_eq!(first.meta.created_at_ms, T0);
    assert_eq!(first.meta.build_commit, "feedbeef");
    core.close().await.unwrap();

    *clock.0.lock() = T0 + 23 * HOUR;
    let core = Core::open(cfg_at(dir.path(), &clock), unlock())
        .await
        .unwrap();
    assert_eq!(kinds(dir.path()).len(), 1, "not due yet");
    core.sync_compact_if_due();
    assert_eq!(kinds(dir.path()).len(), 1, "not due on the tick either");

    *clock.0.lock() = T0 + 25 * HOUR;
    core.sync_compact_if_due();
    assert_eq!(
        kinds(dir.path()),
        [SnapshotKind::Daily, SnapshotKind::Daily]
    );
    core.close().await.unwrap();
}

/// A snapshot that cannot be written does not fail the open.
#[tokio::test]
async fn a_snapshot_that_cannot_be_written_does_not_fail_the_open() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("snapshots"), b"in the way").unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    assert!(core.snapshots().is_empty());
    assert!(matches!(
        core.create_snapshot(),
        Err(CoreError::Db(DbError::Snapshot { .. }))
    ));
    core.close().await.unwrap();
}

#[tokio::test]
async fn a_manual_snapshot_verifies_and_is_listed_first() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock(PLMutex::new(T0)));
    let core = Core::open(cfg_at(dir.path(), &clock), unlock())
        .await
        .unwrap();
    *clock.0.lock() = T0 + 1000;
    let snap = core.create_snapshot().unwrap();
    assert_eq!(snap.meta.kind, SnapshotKind::Manual);
    assert_eq!(core.snapshots()[0].id, snap.id);
    let v = core.verify_snapshot(&snap.id).unwrap();
    assert!(v.is_ok(), "{:?}", v.problems);
    assert_eq!(v.sha256, snap.meta.sha256);
    assert!(matches!(
        core.verify_snapshot("nope"),
        Err(CoreError::Db(DbError::NoSuchSnapshot { .. }))
    ));
    core.close().await.unwrap();
}

/// The view answers queries as the vault did when the snapshot was taken,
/// opens beside the live vault, which keeps its lock, refuses every write
/// with its own error, and leaves the snapshot's bytes as they were.
#[tokio::test]
async fn a_snapshot_opens_read_only_beside_the_live_vault() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock(PLMutex::new(T0)));
    let live = Core::open(cfg_at(dir.path(), &clock), unlock())
        .await
        .unwrap();
    let task = task_titled(&live, "Before the snapshot").await;
    *clock.0.lock() = T0 + 1000;
    let snap = live.create_snapshot().unwrap();
    let later = task_titled(&live, "After the snapshot").await;
    let bytes = std::fs::read(&snap.path).unwrap();

    let view = Core::open_snapshot(cfg_at(dir.path(), &clock), unlock(), &snap.id)
        .await
        .unwrap();
    assert_eq!(
        view.viewed_snapshot().map(|s| s.id.as_str()),
        Some(snap.id.as_str())
    );
    let in_view = view.query(Query::EntityById(task)).await.unwrap();
    let in_live = live.query(Query::EntityById(task)).await.unwrap();
    assert_eq!(format!("{in_view:?}"), format!("{in_live:?}"));
    assert!(matches!(in_view, QueryResult::Task(_)), "{in_view:?}");
    assert!(
        !format!("{:?}", view.query(Query::EntityById(later)).await).contains("After the snapshot")
    );

    let refused = view
        .submit(Command::CreateTask(TaskDraft {
            title: "nope".into(),
            ..Default::default()
        }))
        .await
        .unwrap_err();
    assert!(
        matches!(&refused, CoreError::ReadOnlySnapshot { id } if *id == snap.id),
        "{refused:?}"
    );
    assert!(matches!(
        view.compact_op_log(),
        Err(CoreError::ReadOnlySnapshot { .. })
    ));
    assert!(matches!(
        view.rebuild_projection(),
        Err(CoreError::ReadOnlySnapshot { .. })
    ));
    assert!(matches!(
        view.create_snapshot(),
        Err(CoreError::ReadOnlySnapshot { .. })
    ));
    let n = core_snapshot_count(dir.path());
    view.snapshot_if_due();
    assert_eq!(
        core_snapshot_count(dir.path()),
        n,
        "a view takes no snapshot"
    );
    view.close().await.unwrap();

    // The live vault was writable throughout.
    task_titled(&live, "Still writable").await;
    live.close().await.unwrap();
    assert_eq!(std::fs::read(&snap.path).unwrap(), bytes);
}

fn core_snapshot_count(dir: &std::path::Path) -> usize {
    Core::list_snapshots(dir).len()
}

/// A restore waits for the vault to close, then puts the snapshot back and
/// moves the vault aside; the snapshot stays.
#[tokio::test]
async fn restoring_a_snapshot_puts_the_vault_back_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock(PLMutex::new(T0)));
    let live = Core::open(cfg_at(dir.path(), &clock), unlock())
        .await
        .unwrap();
    let kept = task_titled(&live, "Kept").await;
    *clock.0.lock() = T0 + 1000;
    let snap = live.create_snapshot().unwrap();
    let lost = task_titled(&live, "Written after").await;
    assert!(matches!(
        Core::restore_snapshot(&cfg_at(dir.path(), &clock), &snap.id),
        Err(CoreError::VaultLock(_))
    ));
    live.close().await.unwrap();

    let aside = Core::restore_snapshot(&cfg_at(dir.path(), &clock), &snap.id)
        .unwrap()
        .expect("the vault was moved aside");
    assert!(aside.exists());
    assert!(snap.path.exists());
    let core = Core::open(cfg_at(dir.path(), &clock), unlock())
        .await
        .unwrap();
    let kept = format!("{:?}", core.query(Query::EntityById(kept)).await);
    assert!(kept.contains("Kept"), "{kept}");
    let lost = format!("{:?}", core.query(Query::EntityById(lost)).await);
    assert!(!lost.contains("Written after"), "{lost}");
    core.close().await.unwrap();
}
