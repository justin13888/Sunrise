//! A device with more unsent edits than the relay takes at once sends all of
//! them (#1467).
//!
//! The relay charges each batch its ops: ten seconds' worth at once, 500 at the
//! default, and 50 a second after that. It refuses the rest with `429` and
//! `Retry-After`. What it has accepted by then has to count, or the device sends
//! the same first batch for ever and is charged for it each time.

#![allow(clippy::missing_panics_doc, clippy::doc_markdown)]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use sunrise_core::{Clock, Command, Core, Query, QueryResult, SystemClock};
use sunrise_domain::{StreamDraft, TaskDraft};
use sunrise_e2e::{
    open_core_offline, open_synced_core, spawn_relay_with, wait_live, wait_pending_zero,
};
use sunrise_id::EntityRef;
use sunrise_server::store::Store;
use sunrise_server::ServerConfig;

const ROOT: [u8; 32] = [0x42; 32];

/// Past what the budget needs for these, and short of a device that starts over.
const TIMEOUT: Duration = Duration::from_secs(90);

fn relay_on(data: &Path) -> ServerConfig {
    ServerConfig {
        sqlite_path: Some(data.join("meta.db")),
        blob_root: Some(data.join("blobs")),
        ..ServerConfig::default()
    }
}

async fn create_stream(core: &Core) -> EntityRef {
    let draft = StreamDraft {
        name: "Imported".into(),
        ..Default::default()
    };
    core.submit(Command::CreateStream(draft))
        .await
        .expect("create stream")
        .entity
}

async fn create_tasks(core: &Core, stream_id: Option<EntityRef>, n: usize) {
    for i in 0..n {
        core.submit(Command::CreateTask(TaskDraft {
            title: format!("Task {i}"),
            stream_id,
            ..Default::default()
        }))
        .await
        .expect("create task");
    }
}

async fn pending(core: &Core) -> u32 {
    match core.query(Query::SyncStatus).await.expect("sync status") {
        QueryResult::SyncStatus(s) => s.outbox_pending,
        other => panic!("expected sync status, got {other:?}"),
    }
}

/// `inbox` and `other` edits made offline, in two streams and so in two batches
/// or more. Returns how long the relay took to have them all.
async fn sends_all_made_offline(inbox: usize, other: usize, timeout: Duration) -> Duration {
    let (data, vault) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let (addr, _relay) = spawn_relay_with(relay_on(data.path()), |s| s).await;
    let core = open_core_offline(vault.path(), ROOT, addr, clock.clone()).await;
    let stream = create_stream(&core).await;
    create_tasks(&core, None, inbox).await;
    create_tasks(&core, Some(stream), other).await;
    core.shutdown().await;
    drop(core);

    let core = open_synced_core(vault.path(), ROOT, addr, clock).await;
    assert!(pending(&core).await as usize > inbox.max(other));
    let began = tokio::time::Instant::now();
    wait_pending_zero(&core, timeout).await;
    wait_live(&core, TIMEOUT).await;
    let took = began.elapsed();
    core.shutdown().await;
    took
}

#[tokio::test(flavor = "multi_thread")]
async fn edits_made_offline_past_the_op_budget_are_all_sent() {
    sends_all_made_offline(300, 300, TIMEOUT).await;
}

/// The relay takes a batch larger than its whole budget once nothing of the
/// budget is spent, and then makes the next one wait.
#[tokio::test(flavor = "multi_thread")]
async fn a_batch_larger_than_the_op_budget_is_sent() {
    sends_all_made_offline(300, 700, TIMEOUT).await;
}

/// A large import goes out at the rate of the relay's default budget, which is
/// 190 s for these, and at little less.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "minutes long: it waits out the relay's real budget"]
async fn ten_thousand_edits_are_all_sent() {
    let took = sends_all_made_offline(5_000, 5_000, Duration::from_mins(15)).await;
    assert!(took < Duration::from_mins(5), "it took {took:?}");
}

/// A relay put back from a backup lost more than it takes at once.
#[tokio::test(flavor = "multi_thread")]
async fn ops_a_relay_lost_past_the_op_budget_are_all_sent_again() {
    let (data, vault) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let backup = tempfile::tempdir().unwrap();
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let mut unlimited = relay_on(data.path());
    unlimited.limits.enabled = false;
    let (addr, relay) = spawn_relay_with(unlimited, |s| s).await;
    let core = open_synced_core(vault.path(), ROOT, addr, clock.clone()).await;
    let stream = create_stream(&core).await;
    wait_pending_zero(&core, TIMEOUT).await;
    Store::open(Some(&data.path().join("meta.db")))
        .unwrap()
        .backup_to(&backup.path().join("meta.db"))
        .unwrap();
    create_tasks(&core, None, 300).await;
    create_tasks(&core, Some(stream), 300).await;
    wait_pending_zero(&core, TIMEOUT).await;
    core.shutdown().await;
    drop(core);
    relay.abort();
    let _ = relay.await;

    let (addr, _relay) = spawn_relay_with(relay_on(backup.path()), |s| s).await;
    let core = open_synced_core(vault.path(), ROOT, addr, clock).await;
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while pending(&core).await == 0 {
        assert!(tokio::time::Instant::now() < deadline, "nothing sent again");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    wait_pending_zero(&core, TIMEOUT).await;
    core.shutdown().await;
}
