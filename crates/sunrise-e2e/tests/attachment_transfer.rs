//! What a large attachment does while it moves, and what is left of one that is
//! removed (#1490), over the real relay.
//!
//! * [`ops_keep_flowing_while_a_large_file_uploads`]: the relay's upload limit
//!   is far below the file's size, so the upload is certainly still running
//!   when the ops cross.
//! * [`an_upload_cut_off_half_way_goes_on_from_there`] and
//!   [`a_download_cut_off_half_way_goes_on_from_there`]: the link drops part of
//!   the way through, and the device is closed and opened again.
//! * [`a_removed_file_leaves_the_device_and_the_relay_after_30_days`].
//! * [`a_released_client_still_reads_a_new_clients_file`]: `core-v0.2.0` reads
//!   a blob whole, through a route no later client calls.

#![allow(clippy::missing_panics_doc)]

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use sunrise_core::{AttachError, Clock, Command, Core, SystemClock, TransferDirection};
use sunrise_crypto::blob_chunk::{open_chunk, CHUNK_PLAINTEXT_LEN};
use sunrise_domain::{Attachment, TaskDraft};
use sunrise_e2e::chaos::{ToxicConfig, DEFAULT_FUZZ_SEED};
use sunrise_e2e::{
    open_core_with_factory, open_paired_core, open_paired_core_with_factory, open_synced_core,
    spawn_relay_unlimited, spawn_relay_with, toxic_ws_factory, wait_live, wait_tasks_converge,
};
use sunrise_id::EntityRef;
use sunrise_server::{ServerConfig, ServerState};

const ROOT: [u8; 32] = [0x42; 32];
const TIMEOUT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(2);
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const MIB: usize = 1024 * 1024;

/// The system's clock, and as many days ahead as a test has moved it.
#[derive(Debug, Default)]
struct Ahead(AtomicU64);

impl Clock for Ahead {
    fn now_ms(&self) -> u64 {
        SystemClock.now_ms() + self.0.load(Ordering::Relaxed)
    }
    fn timezone(&self) -> String {
        "UTC".to_owned()
    }
}

fn a_file(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from(i % 251).expect("a modulus below 256 fits a byte"))
        .collect()
}

async fn a_task(core: &Core, title: &str) -> EntityRef {
    core.submit(Command::CreateTask(TaskDraft {
        title: title.into(),
        ..Default::default()
    }))
    .await
    .expect("create task")
    .entity
}

async fn attach(core: &Core, task: EntityRef, bytes: &[u8]) -> Attachment {
    core.attach_file(task, "plan.pdf".into(), "application/pdf".into(), bytes)
        .await
        .expect("attach the file")
}

/// Wait until `done`, or fail naming `what`.
async fn until(what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(TIMEOUT, async {
        while !done() {
            tokio::time::sleep(POLL).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting until {what}"));
}

/// The bytes `core`'s running transfer in `direction` has done, if one runs.
fn done_bytes(core: &Core, direction: TransferDirection) -> Option<u64> {
    core.attachment_transfers()
        .into_iter()
        .find(|t| t.direction == direction)
        .map(|t| t.done_bytes)
}

async fn wait_known(core: &Core, id: EntityRef) {
    tokio::time::timeout(TIMEOUT, async {
        while matches!(
            core.attachment_bytes(id).await,
            Err(AttachError::NotFound { .. })
        ) {
            tokio::time::sleep(POLL).await;
        }
    })
    .await
    .expect("the attachment's row arrives");
}

/// A relay that takes less than half of this file in a minute, and takes it
/// all the same: the upload waits for the limit, and nothing else does.
#[tokio::test(flavor = "multi_thread")]
async fn ops_keep_flowing_while_a_large_file_uploads() {
    let mut config = ServerConfig::default();
    config.limits.blob_upload_bytes_per_min = 2 * MIB as u64;
    let (addr, relay) = spawn_relay_with(config, |s| s).await;
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let a = open_synced_core(dir_a.path(), ROOT, addr, Arc::clone(&clock)).await;
    let b = open_paired_core(dir_b.path(), &a, addr, Arc::clone(&clock)).await;
    wait_live(&a, TIMEOUT).await;
    wait_live(&b, TIMEOUT).await;
    let task = a_task(&a, "Send the plan").await;
    let att = attach(&a, task, &a_file(8 * MIB)).await;
    until("the upload has moved some chunks", || {
        done_bytes(&a, TransferDirection::Upload).is_some_and(|done| done > 0)
    })
    .await;

    for title in ["Ring the surveyor", "Book the van", "Return the keys"] {
        a_task(&a, title).await;
    }
    wait_tasks_converge(&a, &b, 4, Duration::from_secs(20)).await;
    a_task(&b, "Water the plants").await;
    wait_tasks_converge(&a, &b, 5, Duration::from_secs(20)).await;

    assert!(
        a.attachment_upload_pending(&att).expect("the queue"),
        "the ops crossed while the file was still on its way"
    );
    a.shutdown().await;
    b.shutdown().await;
    relay.abort();
}

/// Reopen `dir`'s vault, bound to a clean link.
async fn reopened(dir: &Path, addr: std::net::SocketAddr) -> Arc<Core> {
    let core = open_synced_core(dir, ROOT, addr, Arc::new(SystemClock)).await;
    wait_live(&core, TIMEOUT).await;
    core
}

/// The least `done_bytes` seen while `core` moves a file in `direction` until
/// `finished`: where the transfer took off from.
async fn took_off_from(
    core: &Core,
    direction: TransferDirection,
    mut finished: impl FnMut() -> bool,
) -> Option<u64> {
    let mut least = None;
    until("the transfer has finished", || {
        if let Some(done) = done_bytes(core, direction) {
            least = Some(least.map_or(done, |l: u64| l.min(done)));
        }
        finished()
    })
    .await;
    least
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_cut_off_half_way_goes_on_from_there() {
    let (addr, relay) = spawn_relay_unlimited().await;
    let dir = tempfile::tempdir().unwrap();
    let (factory, link) = toxic_ws_factory(addr, ToxicConfig::passthrough(), DEFAULT_FUZZ_SEED);
    let a = open_core_with_factory(dir.path(), ROOT, addr, Arc::new(SystemClock), factory).await;
    wait_live(&a, TIMEOUT).await;
    let task = a_task(&a, "Send the plan").await;
    let bytes = a_file(24 * MIB);
    let att = attach(&a, task, &bytes).await;
    let quarter = 6 * MIB as u64;
    until("a quarter of the file is up", || {
        done_bytes(&a, TransferDirection::Upload).is_some_and(|done| done >= quarter)
    })
    .await;
    link.partition(true);
    until("the attempt has ended", || {
        a.attachment_transfers().is_empty()
    })
    .await;
    assert!(a.attachment_upload_pending(&att).expect("the queue"));
    a.shutdown().await;
    drop(a);

    let a = reopened(dir.path(), addr).await;
    let from = took_off_from(&a, TransferDirection::Upload, || {
        !a.attachment_upload_pending(&att).expect("the queue")
    })
    .await;
    assert!(
        from.is_some_and(|from| from >= quarter),
        "the second attempt started at {from:?}, with {quarter} up already"
    );

    let dir_b = tempfile::tempdir().unwrap();
    let b = open_paired_core(dir_b.path(), &a, addr, Arc::new(SystemClock)).await;
    wait_live(&b, TIMEOUT).await;
    wait_known(&b, att.id).await;
    b.fetch_attachment(att.id).await.expect("download");
    assert_eq!(b.attachment_bytes(att.id).await.expect("read"), bytes);
    a.shutdown().await;
    b.shutdown().await;
    relay.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_cut_off_half_way_goes_on_from_there() {
    let (addr, relay) = spawn_relay_unlimited().await;
    let (dir_a, dir_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let a = open_synced_core(dir_a.path(), ROOT, addr, Arc::clone(&clock)).await;
    let (factory, link) = toxic_ws_factory(addr, ToxicConfig::passthrough(), DEFAULT_FUZZ_SEED);
    let b =
        open_paired_core_with_factory(dir_b.path(), &a, addr, Arc::clone(&clock), factory).await;
    wait_live(&a, TIMEOUT).await;
    wait_live(&b, TIMEOUT).await;
    let task = a_task(&a, "Send the plan").await;
    let bytes = a_file(24 * MIB);
    let att = attach(&a, task, &bytes).await;
    until("the file is on the relay", || {
        !a.attachment_upload_pending(&att).expect("the queue")
    })
    .await;
    wait_known(&b, att.id).await;

    let asked = tokio::spawn({
        let b = Arc::clone(&b);
        async move { b.fetch_attachment(att.id).await }
    });
    let quarter = 6 * MIB as u64;
    until("a quarter of the file is here", || {
        done_bytes(&b, TransferDirection::Download).is_some_and(|done| done >= quarter)
    })
    .await;
    link.partition(true);
    until("the attempt has ended", || {
        b.attachment_transfers().is_empty()
    })
    .await;
    assert!(!b.attachment_is_local(&att).expect("locality"));
    link.partition(false);
    let from = took_off_from(&b, TransferDirection::Download, || {
        b.attachment_is_local(&att).expect("locality")
    })
    .await;
    assert!(
        from.is_some_and(|from| from >= quarter),
        "the second attempt started at {from:?}, with {quarter} here already"
    );
    asked.await.expect("join").expect("the caller is answered");
    assert_eq!(b.attachment_bytes(att.id).await.expect("read"), bytes);
    a.shutdown().await;
    b.shutdown().await;
    relay.abort();
}

/// The task is deleted, its file outlasts 29 days with a restore that needs no
/// network to read it, and a second deletion left alone erases it: here, and
/// on the relay once its own grace period is over.
#[tokio::test(flavor = "multi_thread")]
async fn a_removed_file_leaves_the_device_and_the_relay_after_30_days() {
    let mut held: Option<ServerState> = None;
    let (addr, relay) = spawn_relay_with(ServerConfig::default(), |state| {
        held = Some(state.clone());
        state
    })
    .await;
    let state = held.expect("the harness hands back the relay's own state");
    let collected = |days: u64| {
        let state = &state;
        async move {
            let now_ms = SystemClock.now_ms() + days * DAY_MS;
            sunrise_server::admin::maintenance::run(state, now_ms, false)
                .await
                .expect("a maintenance pass")
                .blobs_collected
        }
    };
    let dir = tempfile::tempdir().unwrap();
    let ahead = Arc::new(Ahead::default());
    let a = open_synced_core(dir.path(), ROOT, addr, Arc::clone(&ahead) as Arc<dyn Clock>).await;
    wait_live(&a, TIMEOUT).await;
    let task = a_task(&a, "Send the plan").await;
    let bytes = a_file(CHUNK_PLAINTEXT_LEN + 9);
    let att = attach(&a, task, &bytes).await;
    until("the file is on the relay", || {
        !a.attachment_upload_pending(&att).expect("the queue")
    })
    .await;

    let delete = || async {
        a.submit(Command::DeleteTask(task)).await.expect("delete");
        a.attachment_transfers_settled().await;
        // Two of the harness's resync rounds, each with its transfers.
        tokio::time::sleep(Duration::from_millis(600)).await;
    };
    delete().await;
    ahead.0.store(29 * DAY_MS, Ordering::Relaxed);
    tokio::time::sleep(Duration::from_millis(600)).await;
    a.submit(Command::Restore(task)).await.expect("restore");
    assert_eq!(a.attachment_bytes(att.id).await.expect("read"), bytes);
    assert_eq!(collected(365).await, 0, "nothing was asked of the relay");
    tokio::time::sleep(Duration::from_millis(600)).await;

    delete().await;
    ahead.0.store(60 * DAY_MS, Ordering::Relaxed);
    until("the file has left this device", || {
        !a.attachment_is_local(&att).expect("locality")
    })
    .await;
    assert_eq!(collected(29).await, 0, "the relay's grace period runs");
    assert_eq!(collected(31).await, 1, "and then the ciphertext goes");
    a.shutdown().await;
    relay.abort();
}

/// `core-v0.2.0` asks for a blob whole and splits it by the sizes the format
/// fixes. A file a new client uploaded still opens that way.
#[tokio::test(flavor = "multi_thread")]
async fn a_released_client_still_reads_a_new_clients_file() {
    let (addr, relay) = spawn_relay_unlimited().await;
    let dir = tempfile::tempdir().unwrap();
    let a = reopened(dir.path(), addr).await;
    let task = a_task(&a, "Send the plan").await;
    let bytes = a_file(CHUNK_PLAINTEXT_LEN * 2 + 77);
    let att = attach(&a, task, &bytes).await;
    until("the file is on the relay", || {
        !a.attachment_upload_pending(&att).expect("the queue")
    })
    .await;

    let name = format!("blb_{}", hex::encode(&att.ciphertext_hash[..16]));
    let whole = sunrise_relay_client::api::Client::new(&format!("http://{addr}"))
        .expect("a client")
        .with_credential(
            "AccountToken",
            sunrise_relay_client::api::Credential::Bearer(
                sunrise_relay_client::api::SecretString::from("anyone".to_owned()),
            ),
        )
        .fetch_blob(&name, sunrise_relay_client::api::FetchBlobParams::default())
        .await
        .expect("the whole blob")
        .into_inner();
    let mut plain = Vec::new();
    for (idx, sealed) in (0u32..).zip(whole.chunks(CHUNK_PLAINTEXT_LEN + 16)) {
        plain.extend(
            open_chunk(&att.blob_key, &att.blob_id, idx, att.chunk_count, sealed)
                .expect("the chunk opens"),
        );
    }
    assert_eq!(plain, bytes);
    a.shutdown().await;
    relay.abort();
}
