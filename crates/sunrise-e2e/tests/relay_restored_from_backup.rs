//! Issues #1467 and #1593: a relay put back from a backup gets back what it had
//! acknowledged since the backup was taken, ops and attached files (ADR-0086).
//!
//! Real `Core`s and the real relay over its durable log. The relay is backed up
//! and goes on; later it is stopped, and started on the backup.
//! It reports nothing then: no gap, and nothing to replay. Each case ends with
//! what a device that was not there holds, since that is what a lost op is.

#![allow(clippy::missing_panics_doc, clippy::doc_markdown)]

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use sunrise_core::{
    Clock, Command, Core, Query, QueryResult, RelayRepair, SyncStatus, SystemClock,
};
use sunrise_domain::TaskDraft;
use sunrise_e2e::{
    canonical_tasks, open_core_offline, open_paired_core, open_synced_core, spawn_relay_with,
    wait_live, wait_pending_zero, wait_tasks_converge,
};
use sunrise_id::EntityRef;
use sunrise_server::store::Store;
use sunrise_server::ServerConfig;
use tokio::task::JoinHandle;

const ROOT: [u8; 32] = [0x42; 32];
const TIMEOUT: Duration = Duration::from_secs(60);

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

/// What `sunrise-server admin backup` copies: the database as of one moment,
/// while the relay runs, and the blobs.
fn back_up(data: &Path, to: &Path) {
    let db = Store::open(Some(&data.join("meta.db"))).unwrap();
    db.backup_to(&to.join("meta.db")).unwrap();
    if data.join("blobs").exists() {
        copy_dir(&data.join("blobs"), &to.join("blobs"));
    }
}

/// The relay whose files are all under `data`.
async fn relay_on(data: &Path) -> (SocketAddr, JoinHandle<()>) {
    let config = ServerConfig {
        sqlite_path: Some(data.join("meta.db")),
        blob_root: Some(data.join("blobs")),
        ..ServerConfig::default()
    };
    spawn_relay_with(config, |s| s).await
}

async fn stop_relay(relay: JoinHandle<()>) {
    relay.abort();
    let _ = relay.await;
}

async fn close(core: Arc<Core>) {
    core.shutdown().await;
}

async fn create_task(core: &Core, title: &str) -> EntityRef {
    let created = core.submit(Command::CreateTask(TaskDraft {
        title: title.into(),
        ..Default::default()
    }));
    created.await.expect("create task").entity
}

async fn status(core: &Core) -> SyncStatus {
    match core.query(Query::SyncStatus).await.expect("sync status") {
        QueryResult::SyncStatus(s) => s,
        other => panic!("expected sync status, got {other:?}"),
    }
}

/// Wait until every stream `core` found the relay behind on is `repair`, and
/// there is one.
async fn wait_repair(core: &Core, repair: RelayRepair) {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    loop {
        let behind = status(core).await.relay_behind;
        if !behind.is_empty() && behind.iter().all(|b| b.repair == repair) {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "never {repair:?}: {behind:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The writer comes back, and sends again what the relay had acknowledged. A
/// device paired after that, which can only have it from the relay, holds it.
#[tokio::test(flavor = "multi_thread")]
async fn a_relay_restored_from_a_backup_gets_acknowledged_ops_back() {
    let (data, backup) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);

    let (addr, relay) = relay_on(data.path()).await;
    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    create_task(&a, "in the backup").await;
    wait_live(&a, TIMEOUT).await;
    wait_pending_zero(&a, TIMEOUT).await;
    assert_eq!(status(&a).await.relay_behind, [], "the relay lost nothing");
    back_up(data.path(), backup.path());
    close(a).await;
    stop_relay(relay).await;

    let (addr, relay) = relay_on(data.path()).await;
    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    for i in 0..5 {
        create_task(&a, &format!("acknowledged since, {i}")).await;
    }
    wait_live(&a, TIMEOUT).await;
    wait_pending_zero(&a, TIMEOUT).await;
    assert_eq!(status(&a).await.relay_behind, [], "nor over a restart");
    close(a).await;
    stop_relay(relay).await;

    let (addr, _relay) = relay_on(backup.path()).await;
    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    // Written before the relay is asked anything: it is sent after what is
    // below it.
    create_task(&a, "written after the restore").await;
    wait_repair(&a, RelayRepair::Restored).await;
    wait_pending_zero(&a, TIMEOUT).await;

    let b = open_paired_core(dir_b.path(), &a, addr, clock.clone()).await;
    wait_live(&b, TIMEOUT).await;
    wait_tasks_converge(&a, &b, 7, TIMEOUT).await;
    assert_eq!(canonical_tasks(&a).await, canonical_tasks(&b).await);
    close(a).await;
    close(b).await;
}

/// The writer does not come back at first. Another device holds what it wrote, and
/// gives the relay a snapshot record with it. A device that was away then learns from
/// that one's next edit that something is missing, and finds the record. The relay
/// does not have the ops the record states, so the device has the edits and says that
/// the ops are missing, until the writer is back and the relay has them again.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_gives_back_what_another_wrote_and_the_relay_lost() {
    let (data, backup) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (dir_a, dir_b, dir_c) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);

    let (addr, relay) = relay_on(data.path()).await;
    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    let b = open_paired_core(dir_b.path(), &a, addr, clock.clone()).await;
    let c = open_paired_core(dir_c.path(), &a, addr, clock.clone()).await;
    for core in [&a, &b, &c] {
        wait_live(core, TIMEOUT).await;
    }
    create_task(&a, "in the backup").await;
    wait_tasks_converge(&a, &b, 1, TIMEOUT).await;
    wait_tasks_converge(&a, &c, 1, TIMEOUT).await;
    for core in [a, b, c] {
        wait_pending_zero(&core, TIMEOUT).await;
        close(core).await;
    }
    back_up(data.path(), backup.path());
    stop_relay(relay).await;

    let (addr, relay) = relay_on(data.path()).await;
    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    let b = open_synced_core(dir_b.path(), ROOT, addr, clock.clone()).await;
    for i in 0..3 {
        create_task(&a, &format!("only A and B have it, {i}")).await;
    }
    wait_tasks_converge(&a, &b, 4, TIMEOUT).await;
    wait_pending_zero(&b, TIMEOUT).await;
    close(a).await;
    close(b).await;
    stop_relay(relay).await;

    let (addr, _relay) = relay_on(backup.path()).await;
    let b = open_synced_core(dir_b.path(), ROOT, addr, clock.clone()).await;
    wait_repair(&b, RelayRepair::Restored).await;
    create_task(&b, "names what it had seen of A").await;
    wait_pending_zero(&b, TIMEOUT).await;

    let c = open_core_offline(dir_c.path(), ROOT, addr, clock.clone()).await;
    assert_eq!(
        canonical_tasks(&c).await.len(),
        1,
        "C was away for the rest"
    );
    close(c).await;
    let c = open_synced_core(dir_c.path(), ROOT, addr, clock.clone()).await;
    wait_tasks_converge(&b, &c, 5, TIMEOUT).await;
    assert_eq!(canonical_tasks(&b).await, canonical_tasks(&c).await);
    assert_ne!(status(&c).await.missing_ops, 0, "it shows the gap");

    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while status(&c).await.missing_ops > 0 {
        assert!(tokio::time::Instant::now() < deadline, "the gap stays");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(canonical_tasks(&b).await, canonical_tasks(&c).await);
    close(a).await;
    close(b).await;
    close(c).await;
}

/// A file attached after the backup. The relay has its bytes again once the
/// device that attached it is back, so a device paired after that can read it.
#[tokio::test(flavor = "multi_thread")]
async fn a_relay_restored_from_a_backup_gets_attached_files_back() {
    let (data, backup) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let bytes = vec![7; 600 * 1024];

    let (addr, relay) = relay_on(data.path()).await;
    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    let task = create_task(&a, "with a file").await;
    wait_live(&a, TIMEOUT).await;
    wait_pending_zero(&a, TIMEOUT).await;
    back_up(data.path(), backup.path());
    let att = a
        .attach_file(task, "plan.pdf".into(), "application/pdf".into(), &bytes)
        .await
        .expect("attach");
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while a.attachment_upload_pending(&att).expect("the queue") {
        assert!(tokio::time::Instant::now() < deadline, "never uploaded");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    wait_pending_zero(&a, TIMEOUT).await;
    close(a).await;
    stop_relay(relay).await;

    let (addr, _relay) = relay_on(backup.path()).await;
    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    wait_repair(&a, RelayRepair::Restored).await;
    let b = open_paired_core(dir_b.path(), &a, addr, clock.clone()).await;
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    loop {
        match b.attachment_bytes(att.id).await {
            Ok(read) => break assert_eq!(read, bytes),
            Err(e) => assert!(tokio::time::Instant::now() < deadline, "never came: {e}"),
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    close(a).await;
    close(b).await;
}
