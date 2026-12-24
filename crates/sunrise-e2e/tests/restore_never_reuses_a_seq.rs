//! A vault put back from a snapshot must never sign a second op at a
//! position its peers already hold (ADR-0079).
//!
//! A restore replaces `vault.db` with an older copy, whose op log ends before
//! ops this device has already sent. An edit made before the relay replays
//! them would take the next `seq` of the *older* log. Peers hold another op
//! there, keep the new one as fork evidence and never apply it: the edit is
//! lost everywhere but here.

#![allow(clippy::missing_panics_doc, clippy::doc_markdown)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use sunrise_core::{Clock, Command, Core, CoreConfig, SystemClock, SystemRng};
use sunrise_domain::TaskDraft;
use sunrise_e2e::{
    canonical_tasks, open_core_offline, open_paired_core, open_synced_core, spawn_relay_with,
    wait_live, wait_pending_zero, wait_tasks_converge,
};
use sunrise_server::ServerConfig;

const ROOT: [u8; 32] = [0x42; 32];
const TIMEOUT: Duration = Duration::from_secs(30);

async fn create_task(core: &Core, title: &str) {
    core.submit(Command::CreateTask(TaskDraft {
        title: title.into(),
        ..Default::default()
    }))
    .await
    .expect("create task");
}

fn cfg(dir: &Path) -> CoreConfig {
    CoreConfig::with_clock(
        dir.to_path_buf(),
        "0.1.0+restore",
        Arc::new(SystemClock),
        Arc::new(SystemRng),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_made_offline_after_a_restore_reaches_the_peer() {
    let (addr, _relay) = spawn_relay_with(ServerConfig::default(), |s| s).await;
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);

    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    let b = open_paired_core(dir_b.path(), &a, addr, clock.clone()).await;
    wait_live(&a, TIMEOUT).await;
    wait_live(&b, TIMEOUT).await;
    create_task(&a, "before the snapshot").await;
    wait_tasks_converge(&a, &b, 1, TIMEOUT).await;
    let snapshot = a.create_snapshot().expect("snapshot");

    for i in 0..3 {
        create_task(&a, &format!("after the snapshot {i}")).await;
    }
    wait_pending_zero(&a, TIMEOUT).await;
    wait_tasks_converge(&a, &b, 4, TIMEOUT).await;
    a.shutdown().await;
    drop(a);

    Core::restore_snapshot(&cfg(dir_a.path()), &snapshot.id).expect("restore");
    let a = open_core_offline(dir_a.path(), ROOT, addr, clock.clone()).await;
    create_task(&a, "written offline after the restore").await;
    a.shutdown().await;
    drop(a);

    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    wait_live(&a, TIMEOUT).await;
    wait_tasks_converge(&a, &b, 5, TIMEOUT).await;
    assert_eq!(canonical_tasks(&a).await, canonical_tasks(&b).await);
    for core in [&a, &b] {
        assert_eq!(core.chain_integrity().expect("integrity").forks, 0);
    }
    a.shutdown().await;
    b.shutdown().await;
}

/// What this device wrote after the snapshot and never sent is queued again:
/// the restore must not leave a hole no replica can fill.
#[tokio::test(flavor = "multi_thread")]
async fn unsent_edits_made_after_the_snapshot_still_reach_the_peer() {
    let (addr, _relay) = spawn_relay_with(ServerConfig::default(), |s| s).await;
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);

    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    let b = open_paired_core(dir_b.path(), &a, addr, clock.clone()).await;
    wait_live(&a, TIMEOUT).await;
    wait_live(&b, TIMEOUT).await;
    create_task(&a, "before the snapshot").await;
    wait_tasks_converge(&a, &b, 1, TIMEOUT).await;
    let snapshot = a.create_snapshot().expect("snapshot");
    a.shutdown().await;
    drop(a);

    let a = open_core_offline(dir_a.path(), ROOT, addr, clock.clone()).await;
    create_task(&a, "written offline, never sent").await;
    a.shutdown().await;
    drop(a);

    Core::restore_snapshot(&cfg(dir_a.path()), &snapshot.id).expect("restore");
    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    create_task(&a, "written after the restore").await;
    wait_live(&a, TIMEOUT).await;
    wait_tasks_converge(&a, &b, 3, TIMEOUT).await;
    for core in [&a, &b] {
        let chain = core.chain_integrity().expect("integrity");
        assert_eq!((chain.forks, chain.wanted), (0, 0));
    }
    a.shutdown().await;
    b.shutdown().await;
}

/// The other way back, a copy beside the vault (`Core::restore_vault_backup`),
/// and twice over: the second restore replaces a vault the first one made.
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_beside_the_vault_restored_twice_reuses_nothing() {
    let (addr, _relay) = spawn_relay_with(ServerConfig::default(), |s| s).await;
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);

    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    let b = open_paired_core(dir_b.path(), &a, addr, clock.clone()).await;
    wait_live(&a, TIMEOUT).await;
    wait_live(&b, TIMEOUT).await;
    create_task(&a, "in the copy").await;
    wait_tasks_converge(&a, &b, 1, TIMEOUT).await;
    let copy = a.create_snapshot().expect("snapshot").path;
    create_task(&a, "after the copy").await;
    wait_pending_zero(&a, TIMEOUT).await;
    wait_tasks_converge(&a, &b, 2, TIMEOUT).await;
    a.shutdown().await;
    drop(a);

    // Two restores before any open: only the first replaced file holds what
    // was written after the copy.
    let beside = dir_a.path().join("vault.db.pre-rebuild.bak");
    for _ in 0..2 {
        std::fs::copy(&copy, &beside).unwrap();
        Core::restore_vault_backup(&cfg(dir_a.path()), &beside).expect("restore");
    }
    let a = open_core_offline(dir_a.path(), ROOT, addr, clock.clone()).await;
    create_task(&a, "written offline after the restores").await;
    a.shutdown().await;
    drop(a);

    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    wait_live(&a, TIMEOUT).await;
    wait_tasks_converge(&a, &b, 3, TIMEOUT).await;
    for core in [&a, &b] {
        let chain = core.chain_integrity().expect("integrity");
        assert_eq!((chain.forks, chain.wanted), (0, 0));
    }
    a.shutdown().await;
    b.shutdown().await;
}

/// The replaced file is gone, so nothing says which positions were used. The
/// device skips far ahead rather than guess, and the relay fills in the rest.
#[tokio::test(flavor = "multi_thread")]
async fn a_replaced_vault_that_cannot_be_read_still_costs_no_edit() {
    let (addr, _relay) = spawn_relay_with(ServerConfig::default(), |s| s).await;
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);

    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    let b = open_paired_core(dir_b.path(), &a, addr, clock.clone()).await;
    wait_live(&a, TIMEOUT).await;
    wait_live(&b, TIMEOUT).await;
    create_task(&a, "before the snapshot").await;
    wait_tasks_converge(&a, &b, 1, TIMEOUT).await;
    let snapshot = a.create_snapshot().expect("snapshot");
    create_task(&a, "after the snapshot").await;
    wait_pending_zero(&a, TIMEOUT).await;
    wait_tasks_converge(&a, &b, 2, TIMEOUT).await;
    a.shutdown().await;
    drop(a);

    let replaced = Core::restore_snapshot(&cfg(dir_a.path()), &snapshot.id)
        .expect("restore")
        .expect("a vault was replaced");
    std::fs::write(&replaced, b"not a vault").unwrap();
    let a = open_core_offline(dir_a.path(), ROOT, addr, clock.clone()).await;
    create_task(&a, "written offline after the restore").await;
    a.shutdown().await;
    drop(a);

    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    wait_live(&a, TIMEOUT).await;
    wait_tasks_converge(&a, &b, 3, TIMEOUT).await;
    for core in [&a, &b] {
        assert_eq!(core.chain_integrity().expect("integrity").forks, 0);
    }
    a.shutdown().await;
    b.shutdown().await;
}

/// A vault nobody else has a copy of goes back to the snapshot and stays
/// there: that is what restoring it is for.
#[tokio::test(flavor = "multi_thread")]
async fn a_vault_that_never_synced_goes_back_to_the_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let addr = "127.0.0.1:9".parse().unwrap();
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let a = open_core_offline(dir.path(), ROOT, addr, clock.clone()).await;
    create_task(&a, "kept").await;
    let snapshot = a.create_snapshot().expect("snapshot");
    create_task(&a, "undone").await;
    a.shutdown().await;
    drop(a);

    Core::restore_snapshot(&cfg(dir.path()), &snapshot.id).expect("restore");
    for _ in 0..2 {
        let a = open_core_offline(dir.path(), ROOT, addr, clock.clone()).await;
        let titles: Vec<String> = canonical_tasks(&a)
            .await
            .into_iter()
            .map(|t| t.title)
            .collect();
        assert_eq!(titles, ["kept"]);
        a.shutdown().await;
    }
}
