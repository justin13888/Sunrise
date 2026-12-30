//! A pinned snapshot record that lacks what the relay evicted, left by one
//! build and repaired by a device of `HEAD` (#1538, ADR-0084).

use std::sync::Arc;
use std::time::Duration;

use sunrise_core::{Clock, CompactionPolicy, SystemClock};
use sunrise_domain::INBOX_STREAM_BYTES;
use sunrise_id::{EntityKind, EntityRef};
use sunrise_sync::{BlobChunk, SnapshotPinned, SseTransport, Transport};

use super::events::take_head_events;
use super::replica::{Closed, HeadReplica};
use super::snapshot::{
    come_back, forgetful_relay, inbox_keys, nothing_left_behind, work_and_publish, Two,
};
use super::step::{Mode, Side};
use super::{open_pair, Pair, POLL};

/// How long a session of the returning side has to catch up in once the pin is
/// repaired, before it is started again. A session of `core-v0.2.0` reads a
/// stream's pin only as it starts, and may first pin its own record again.
const SESSION: Duration = Duration::from_secs(10);

/// How often the returning side's session is started again at most.
const SESSIONS: usize = 6;

/// How often an account is opened for its first device to have the least id.
const ACCOUNTS: usize = 32;

/// Run the leg: A, the device with the least id and of the build `mode` says,
/// is away past what the relay keeps. Its own record then replaces the one that
/// covers what it missed, as `core-v0.2.0` pins it on returning. It comes back
/// `Degraded`, and catches up once B has put back what only B holds. Returns the
/// baseline's commit, or `None` in the control run.
///
/// # Panics
/// When A is not left behind by its own record, does not catch up from the
/// repaired one, or an op is logged as corruption.
pub async fn incomplete_pin_crossing(mode: &Mode) -> Option<String> {
    let dir = tempfile::tempdir().expect("tempdir");
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let _ = take_head_events();

    // B defers to A only where A is the compactor, so A has the least id.
    let mut opened = None;
    for n in 0..ACCOUNTS {
        let (addr, relay, metrics, store) = forgetful_relay().await;
        let vaults = dir.path().join(n.to_string());
        let pair = open_pair(mode, &vaults, addr, &clock)
            .await
            .unwrap_or_else(|(_, refusal)| panic!("the account did not open: {refusal:?}"));
        if pair.device_a < pair.b.device_id() {
            opened = Some((pair, vaults, addr, relay, metrics, store));
            break;
        }
        pair.a.close().await;
        pair.b.shutdown().await;
        relay.abort();
    }
    let (pair, vaults, addr, relay, metrics, store) = opened.expect("a device with the least id");
    let Pair {
        a,
        baseline_ref,
        b,
        device_a,
        root,
    } = pair;
    let device_b = b.device_id();
    let keys = inbox_keys(&b);
    let mut pair = Two {
        a,
        b: Box::new(HeadReplica(Arc::clone(&b))),
        tasks: Vec::new(),
        compactor: Side::B,
        metrics,
    };
    let inbox = EntityRef::new(EntityKind::Stream, INBOX_STREAM_BYTES);
    share_a_task(&mut pair, device_a, device_b, inbox).await;
    nothing_left_behind(&mut pair, Side::A, device_a, store.as_ref(), &keys).await;

    // A's record, before it goes away.
    let incomplete = pair.a.compact().await.expect("A writes its record");
    let mut client = SseTransport::connect(&format!("http://{addr}"));
    wait_pin(&mut client, "A's record", |pin| pin == Some(incomplete)).await;
    let record = read(&mut client, &incomplete).await;
    std::mem::replace(&mut pair.a, Box::new(Closed))
        .close()
        .await;
    work_and_publish(&mut pair, inbox, addr).await;

    // A returns, and its record is the pin again before it has read B's.
    pin_unread(&mut client, &record).await;
    let gaps_before = pair.gaps();
    pair.a = come_back(mode, Side::A, &vaults, root, addr, &clock).await;
    pair.wait(
        "A to be left behind by its own record",
        async |pair| matches!(pair.a.status().await, Ok((state, _)) if state == "Degraded"),
    )
    .await;
    assert!(pair.gaps() > gaps_before, "the relay replayed everything");
    assert!(!pair.equal().await, "A was missing nothing");

    // A week later, for B.
    b.set_compaction_policy(CompactionPolicy {
        repair_after_ms: 0,
        repair_every_ms: 0,
        ..CompactionPolicy::default()
    });
    let mut caught_up = false;
    for _ in 0..SESSIONS {
        wait_pin(&mut client, "B to repair the pin", |pin| {
            pin.is_some_and(|pin| pin != incomplete)
        })
        .await;
        let until = tokio::time::Instant::now() + SESSION;
        while !caught_up && tokio::time::Instant::now() < until {
            tokio::time::sleep(POLL).await;
            caught_up = pair.equal().await && pair.live().await;
        }
        if caught_up || matches!(mode, Mode::HeadOnly) {
            break;
        }
        std::mem::replace(&mut pair.a, Box::new(Closed))
            .close()
            .await;
        pair.a = come_back(mode, Side::A, &vaults, root, addr, &clock).await;
    }
    assert!(caught_up, "A never caught up\n{}", pair.report().await);

    pair.assert_nothing_corrupt().await;
    pair.a.close().await;
    pair.b.close().await;
    relay.abort();
    baseline_ref
}

/// Wait for the two to know each other's features, then for a task A creates to
/// reach both.
async fn share_a_task(pair: &mut Two, device_a: [u8; 16], device_b: [u8; 16], inbox: EntityRef) {
    pair.wait("both sides to know each other's features", async |pair| {
        pair.a.knows(&[device_b]).await
            && pair.a.holds_field_ops_of(&[device_b]).await
            && pair.b.knows(&[device_a]).await
            && pair.b.holds_field_ops_of(&[device_a]).await
            && pair.drained().await
    })
    .await;
    let shared = pair
        .a
        .create_task("before", None, inbox)
        .await
        .expect("create the shared task");
    pair.tasks.push(shared);
    pair.wait("the shared task to reach both", async |pair| {
        pair.equal().await && pair.drained().await
    })
    .await;
}

/// Upload `record` and pin it over whatever is there, unread, as `core-v0.2.0`
/// does. This client has to name the pin it replaces.
async fn pin_unread(client: &mut SseTransport, record: &[u8]) {
    let hash = sunrise_crypto::ciphertext_hash(std::iter::once(record));
    let len = u64::try_from(record.len()).expect("a length");
    let upload = client
        .blob_init(&INBOX_STREAM_BYTES, 1, len)
        .await
        .expect("start the upload");
    client
        .blob_put_chunk(&upload, 0, record)
        .await
        .expect("upload the record");
    let blob = client
        .blob_finalize(&upload, &hash, &[hash])
        .await
        .expect("commit the record");
    let there = client.snapshot_latest(&INBOX_STREAM_BYTES).await;
    let there = there.expect("read the pin").map(|pin| pin.blob_id);
    let pinned = client
        .snapshot_pin(&INBOX_STREAM_BYTES, &blob.blob_id, there.as_ref())
        .await
        .expect("pin the record");
    assert_eq!(pinned, SnapshotPinned::Pinned);
}

/// Poll the relay until its Inbox pin satisfies `done`.
pub(super) async fn wait_pin(
    client: &mut SseTransport,
    what: &str,
    done: impl Fn(Option<[u8; 16]>) -> bool,
) {
    let until = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let pin = client.snapshot_latest(&INBOX_STREAM_BYTES).await;
        if done(pin.expect("read the pin").map(|p| p.blob_id)) {
            return;
        }
        assert!(
            tokio::time::Instant::now() < until,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(POLL).await;
    }
}

/// The committed blob `id`, whole.
async fn read(client: &mut SseTransport, id: &[u8; 16]) -> Vec<u8> {
    let mut record = Vec::new();
    for idx in 0.. {
        match client.blob_fetch_chunk(id, idx, None).await.expect("fetch") {
            BlobChunk::Bytes(chunk) => record.extend(chunk),
            BlobChunk::PastEnd => break,
            BlobChunk::Absent => panic!("the relay lost the pinned blob"),
        }
    }
    record
}
