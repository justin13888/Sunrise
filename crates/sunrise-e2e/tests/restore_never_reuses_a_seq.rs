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
use sunrise_domain::{StreamDraft, TaskDraft};
use sunrise_e2e::{
    canonical_tasks, open_core_offline, open_paired_core, open_synced_core, spawn_relay_with,
    wait_live, wait_pending_zero, wait_tasks_converge,
};
use sunrise_id::EntityRef;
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

async fn create_stream(core: &Core, name: &str) -> EntityRef {
    core.submit(Command::CreateStream(StreamDraft {
        name: name.into(),
        ..Default::default()
    }))
    .await
    .expect("create stream")
    .entity
}

async fn create_task_in(core: &Core, stream: EntityRef, title: &str) -> EntityRef {
    core.submit(Command::CreateTask(TaskDraft {
        title: title.into(),
        stream_id: Some(stream),
        ..Default::default()
    }))
    .await
    .expect("create task in stream")
    .entity
}

/// A device that joined by pairing holds no copy of a key it minted but the
/// one in its vault: it seals each new Stream's key to every other device and
/// never to itself. Its own ops in a Stream made after the copy open here only
/// if the restore carries the key over, sent or not.
#[tokio::test(flavor = "multi_thread")]
async fn a_paired_device_still_reads_and_sends_the_streams_it_made_after_the_copy() {
    let (addr, _relay) = spawn_relay_with(ServerConfig::default(), |s| s).await;
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);

    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    let b = open_paired_core(dir_b.path(), &a, addr, clock.clone()).await;
    wait_live(&a, TIMEOUT).await;
    wait_live(&b, TIMEOUT).await;
    create_task(&b, "before the snapshot").await;
    wait_tasks_converge(&a, &b, 1, TIMEOUT).await;
    let snapshot = b.create_snapshot().expect("snapshot");

    let sent = create_stream(&b, "Sent").await;
    create_task_in(&b, sent, "sent").await;
    wait_pending_zero(&b, TIMEOUT).await;
    wait_tasks_converge(&a, &b, 2, TIMEOUT).await;
    b.shutdown().await;
    drop(b);

    let b = open_core_offline(dir_b.path(), ROOT, addr, clock.clone()).await;
    let unsent = create_stream(&b, "Never sent").await;
    create_task_in(&b, unsent, "never sent").await;
    b.shutdown().await;
    drop(b);

    Core::restore_snapshot(&cfg(dir_b.path()), &snapshot.id).expect("restore");
    // Offline, so nothing but the replaced file can have supplied them.
    let b = open_core_offline(dir_b.path(), ROOT, addr, clock.clone()).await;
    assert_eq!(canonical_tasks(&b).await.len(), 3);
    b.shutdown().await;
    drop(b);

    let b = open_synced_core(dir_b.path(), ROOT, addr, clock.clone()).await;
    wait_live(&b, TIMEOUT).await;
    wait_tasks_converge(&a, &b, 3, TIMEOUT).await;
    for core in [&a, &b] {
        let chain = core.chain_integrity().expect("integrity");
        assert_eq!((chain.forks, chain.wanted), (0, 0));
    }
    a.shutdown().await;
    b.shutdown().await;
}

/// How [`the_next_edit_reaches_the_peer_after`] loses the vault.
enum Loss {
    /// The restore moves the vault aside, and then the file is damaged.
    Replaced,
    /// The vault is gone before the restore.
    BeforeTheRestore,
}

/// The copy is from before this device's first sync, so nothing in it says
/// that a peer can hold its positions, and the vault that would have said so
/// is lost as `loss` has it.
async fn the_next_edit_reaches_the_peer_after(loss: Loss) {
    let (addr, _relay) = spawn_relay_with(ServerConfig::default(), |s| s).await;
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);

    let a = open_core_offline(dir_a.path(), ROOT, addr, clock.clone()).await;
    create_task(&a, "before the first sync").await;
    let snapshot = a.create_snapshot().expect("snapshot");
    a.shutdown().await;
    drop(a);

    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    let b = open_paired_core(dir_b.path(), &a, addr, clock.clone()).await;
    wait_live(&a, TIMEOUT).await;
    wait_live(&b, TIMEOUT).await;
    create_task(&a, "after the first sync").await;
    wait_pending_zero(&a, TIMEOUT).await;
    wait_tasks_converge(&a, &b, 2, TIMEOUT).await;
    a.shutdown().await;
    drop(a);

    let vault = dir_a.path().join("vault.db");
    if matches!(loss, Loss::BeforeTheRestore) {
        std::fs::remove_file(&vault).unwrap();
    }
    let replaced = Core::restore_snapshot(&cfg(dir_a.path()), &snapshot.id).expect("restore");
    match loss {
        Loss::Replaced => std::fs::write(replaced.expect("replaced"), b"not a vault").unwrap(),
        Loss::BeforeTheRestore => assert_eq!(replaced, None),
    }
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

#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_vault_costs_no_edit_when_the_copy_never_synced() {
    the_next_edit_reaches_the_peer_after(Loss::Replaced).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vault_that_was_missing_when_restored_costs_no_edit() {
    the_next_edit_reaches_the_peer_after(Loss::BeforeTheRestore).await;
}

/// The bytes of a file attached after the copy and not uploaded are still in
/// `blobs/`, and only the queue row says to send them.
#[tokio::test(flavor = "multi_thread")]
async fn an_attachment_still_waiting_to_upload_reaches_the_peer() {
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
    let stream = create_stream(&a, "Paperwork").await;
    let task = create_task_in(&a, stream, "send the lease").await;
    let attached = a
        .attach_file(task, "lease.txt".into(), "text/plain".into(), b"the lease")
        .await
        .expect("attach");
    a.shutdown().await;
    drop(a);

    Core::restore_snapshot(&cfg(dir_a.path()), &snapshot.id).expect("restore");
    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    wait_live(&a, TIMEOUT).await;
    wait_tasks_converge(&a, &b, 2, TIMEOUT).await;
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    let bytes = loop {
        match b.attachment_bytes(attached.id).await {
            Ok(bytes) => break bytes,
            Err(e) => assert!(
                tokio::time::Instant::now() < deadline,
                "the attachment never reached the peer: {e}"
            ),
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert_eq!(bytes, b"the lease");
    a.shutdown().await;
    b.shutdown().await;
}
