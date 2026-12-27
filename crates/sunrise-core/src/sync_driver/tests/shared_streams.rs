//! Reading a Stream another account shared with this one through its relay
//! grant (#1341): the `Subscribe` that names it, its frames applied in the
//! share's replica, and a grant the relay withdrew, whether it refused the
//! `Subscribe` or ended the stream.

use super::*;
use crate::sync_driver::frames::SubscribeSet;
use std::collections::HashMap;
use sunrise_domain::StreamDraft;
use sunrise_wire_protocol::SubscribeEntry;
use tokio::sync::Notify;

const GRANT_A: [u8; 16] = [0xa1; 16];
const GRANT_B: [u8; 16] = [0xb2; 16];

/// A relay that serves shared Streams through their grants, refusing a whole
/// `Subscribe` that names a grant it no longer holds in force, as
/// `POST /api/v1/sync/subscribe` does.
#[derive(Default)]
struct GrantRelay {
    inbound: VecDeque<Vec<u8>>,
    /// Grants no longer in force.
    withdrawn: HashSet<[u8; 16]>,
    /// The owner's envelopes each shared Stream replays.
    shared_ops: HashMap<[u8; 16], Vec<Vec<u8>>>,
    /// Every `Subscribe` the relay accepted, in order.
    accepted: Vec<Vec<SubscribeEntry>>,
    /// How many it refused.
    refused: u32,
    /// Attempts the driver made.
    connects: u32,
    /// Report a cursor gap on each shared Stream before its replay.
    gap_on_shared: bool,
    /// The stream of every `OpBatch` the driver sent, in order.
    batches: Vec<[u8; 16]>,
    /// Refuse every `Subscribe` with this code and `Retry-After`.
    refuse_with: Option<(ErrorCode, Option<Duration>)>,
    /// The record each owner pinned for a shared Stream, read through its
    /// grant.
    snapshots: HashMap<[u8; 16], Vec<u8>>,
    /// Every grant a pin or a blob was read through, in order.
    granted_reads: Vec<[u8; 16]>,
    /// The owners' committed blobs, by relay id.
    blobs: HashMap<[u8; 16], Vec<u8>>,
}

type Relay = Arc<parking_lot::Mutex<GrantRelay>>;

struct GrantTransport {
    relay: Relay,
    wake: Arc<Notify>,
}

fn frame(kind: MsgKind, payload: &[u8]) -> Vec<u8> {
    encode_frame(kind, FrameFlags::EMPTY, payload).unwrap()
}

#[async_trait]
impl Transport for GrantTransport {
    async fn send_frame(&mut self, bytes: Vec<u8>) -> Result<(), TransportError> {
        let (h, payload) = decode_frame(&bytes).unwrap();
        let mut relay = self.relay.lock();
        match h.msg_kind {
            MsgKind::Hello => {
                let ack = HelloAck {
                    server_app_v: "grants".into(),
                    wire_proto: 1,
                    crypto_suite: 1,
                    doc_schema_floor: 1,
                    capabilities: 0,
                    server_time_ms: T0,
                };
                let mut buf = Vec::new();
                ciborium::ser::into_writer(&ack, &mut buf).unwrap();
                relay.inbound.push_back(frame(MsgKind::HelloAck, &buf));
            }
            MsgKind::Subscribe => {
                let sub = SubscribePayload::decode(&payload).unwrap();
                if let Some((code, retry_after)) = relay.refuse_with {
                    relay.refused += 1;
                    return Err(TransportError::Server {
                        code: code.as_str(),
                        message: format!("refused: {code}"),
                        retry_after,
                    });
                }
                if sub
                    .streams
                    .iter()
                    .any(|e| e.grant.is_some_and(|g| relay.withdrawn.contains(&g)))
                {
                    relay.refused += 1;
                    return Err(TransportError::Server {
                        code: ErrorCode::RelayGrantRevoked.as_str(),
                        message: "403 Forbidden: RELAY_GRANT_REVOKED".into(),
                        retry_after: None,
                    });
                }
                for entry in &sub.streams {
                    if entry.grant.is_some() && relay.gap_on_shared {
                        let gap = ErrorPayload {
                            code: ErrorCode::SyncCursorGap,
                            reason: "retained ring no longer covers stream".into(),
                            stream_id: Some(entry.stream_id),
                        };
                        relay
                            .inbound
                            .push_back(frame(MsgKind::Error, &gap.encode().unwrap()));
                    }
                    if entry.grant.is_some() {
                        let ops = relay
                            .shared_ops
                            .get(&entry.stream_id)
                            .cloned()
                            .unwrap_or_default();
                        let batch = OpBatchPayload {
                            ops,
                            batch_id: 0,
                            stream_id: entry.stream_id,
                        };
                        relay
                            .inbound
                            .push_back(frame(MsgKind::OpBatch, &batch.encode().unwrap()));
                    }
                    let cu = CaughtUpPayload {
                        stream_id: entry.stream_id,
                    };
                    relay
                        .inbound
                        .push_back(frame(MsgKind::StreamUpdate, &cu.encode().unwrap()));
                }
                relay.accepted.push(sub.streams);
            }
            MsgKind::OpBatch => {
                let batch = OpBatchPayload::decode(&payload).unwrap();
                relay.batches.push(batch.stream_id);
                let ack = AckPayload {
                    batch_id: batch.batch_id,
                    stream_id: batch.stream_id,
                    server_first_seen_ms: T0,
                };
                relay
                    .inbound
                    .push_back(frame(MsgKind::Ack, &ack.encode().unwrap()));
            }
            _ => {}
        }
        drop(relay);
        self.wake.notify_one();
        Ok(())
    }

    async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        loop {
            if let Some(f) = self.relay.lock().inbound.pop_front() {
                return Ok(Some(f));
            }
            self.wake.notified().await;
        }
    }

    async fn close(&mut self) -> Result<(), TransportError> {
        Ok(())
    }

    async fn snapshot_latest_granted(
        &mut self,
        stream_id: &[u8; 16],
        grant: &[u8; 16],
    ) -> Result<Option<sunrise_sync::SnapshotPin>, TransportError> {
        let mut relay = self.relay.lock();
        relay.granted_reads.push(*grant);
        if relay.withdrawn.contains(grant) {
            return Err(TransportError::Server {
                code: ErrorCode::RelayGrantRevoked.as_str(),
                message: "403 Forbidden: RELAY_GRANT_REVOKED".into(),
                retry_after: None,
            });
        }
        Ok(relay
            .snapshots
            .get(stream_id)
            .map(|record| sunrise_sync::SnapshotPin {
                blob_id: crate::snapshot_sync::blob_id_of(record),
                size_bytes: record.len() as u64,
            }))
    }

    async fn blob_fetch_chunk(
        &mut self,
        blob_id: &[u8; 16],
        chunk_idx: u32,
        grant: Option<&[u8; 16]>,
    ) -> Result<sunrise_sync::BlobChunk, TransportError> {
        let mut relay = self.relay.lock();
        relay.granted_reads.extend(grant);
        let found = relay
            .snapshots
            .values()
            .find(|r| crate::snapshot_sync::blob_id_of(r) == *blob_id)
            .or_else(|| relay.blobs.get(blob_id));
        // Every record here is one chunk.
        Ok(match found {
            None => sunrise_sync::BlobChunk::Absent,
            Some(record) if chunk_idx == 0 => sunrise_sync::BlobChunk::Bytes(record.clone()),
            Some(_) => sunrise_sync::BlobChunk::PastEnd,
        })
    }
}

fn grant_factory(relay: &Relay, wake: &Arc<Notify>) -> TransportFactory {
    let (relay, wake) = (Arc::clone(relay), Arc::clone(wake));
    Arc::new(move |_read: CredentialRead| {
        relay.lock().connects += 1;
        let t = GrantTransport {
            relay: Arc::clone(&relay),
            wake: Arc::clone(&wake),
        };
        Box::pin(async move { Ok(Box::new(t) as BoxTransport) }) as ConnectFuture
    })
}

/// The owner's account: a vault of its own, never syncing.
async fn owner(dir: &Path) -> Core {
    Core::open(
        make_cfg(dir),
        Unlock::DevicePaired {
            root: VaultRootKey::from_bytes(ROOT),
            paired: None,
        },
    )
    .await
    .unwrap()
}

async fn new_stream(core: &Core, name: &str) -> sunrise_id::EntityRef {
    core.submit(Command::CreateStream(StreamDraft {
        name: name.into(),
        ..Default::default()
    }))
    .await
    .unwrap()
    .entity
}

async fn task_in(core: &Core, s: sunrise_id::EntityRef, title: &str) {
    core.submit(Command::CreateTask(TaskDraft {
        title: title.into(),
        stream_id: Some(s),
        ..Default::default()
    }))
    .await
    .unwrap();
}

/// A Stream of `owner`'s with a Task on each side of its share with
/// `recipient`, accepted under the relay grant `grant`. Returns the Stream id
/// and the envelopes the owner's relay holds for it.
async fn shared_stream(
    owner: &Core,
    recipient: &Core,
    name: &str,
    grant: [u8; 16],
) -> ([u8; 16], Vec<Vec<u8>>) {
    let s = new_stream(owner, name).await;
    task_in(owner, s, &format!("{name}: before")).await;
    let link = owner
        .share_stream(
            s,
            &recipient.identity_signing_pub(),
            recipient.identity_dh_pub(),
            None,
        )
        .unwrap();
    recipient
        .accept_share(&owner.identity_signing_pub(), &link, grant)
        .unwrap();
    task_in(owner, s, &format!("{name}: after")).await;
    let envs = owner
        .sync_outbox_grouped(&HashSet::new())
        .unwrap()
        .into_iter()
        .filter(|(stream, _)| stream == s.bytes())
        .flat_map(|(_, ops)| ops.into_iter().map(|(_, env)| env))
        .collect();
    (*s.bytes(), envs)
}

fn titles(recipient: &Core, owner: &Core, stream: [u8; 16]) -> Vec<String> {
    let mut t: Vec<String> = recipient
        .shared_stream_tasks(owner.identity_id(), stream)
        .unwrap()
        .into_iter()
        .map(|t| t.title)
        .collect();
    t.sort();
    t
}

fn revoked(recipient: &Core, stream: [u8; 16]) -> bool {
    recipient
        .accepted_streams()
        .unwrap()
        .into_iter()
        .find(|a| a.stream_id == stream)
        .expect("the share is held")
        .grant_revoked_at_ms
        .is_some()
}

fn names(entries: &[SubscribeEntry], stream: [u8; 16]) -> Option<&SubscribeEntry> {
    entries.iter().find(|e| e.stream_id == stream)
}

/// A held share is subscribed to through its grant, its frames land in the
/// share's replica and nowhere in the account's vault, and the next
/// `Subscribe` carries the replica's own cursors for it.
#[tokio::test(start_paused = true)]
async fn a_held_share_is_read_through_its_grant_into_its_replica() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let owner = owner(da.path()).await;
    let recipient = open_arc_with_resync(db.path(), Duration::from_secs(1)).await;
    let (s, envs) = shared_stream(&owner, &recipient, "Garden", GRANT_A).await;

    let owner_device = sunrise_crypto::decode_envelope(&envs[0]).unwrap().device_id;
    let relay: Relay = Arc::default();
    relay.lock().shared_ops.insert(s, envs);
    let wake = Arc::new(Notify::new());
    let mut status = recipient.sync_status();
    recipient.start_sync(grant_factory(&relay, &wake)).unwrap();
    collect_until_live(&mut status).await;

    assert_eq!(
        titles(&recipient, &owner, s),
        ["Garden: after", "Garden: before"],
        "both Tasks render from the replica"
    );
    let first = relay.lock().accepted[0].clone();
    let entry = names(&first, s).expect("the share is subscribed to");
    assert_eq!(entry.grant, Some(GRANT_A));
    assert!(entry.cursors.is_empty(), "nothing was read yet");
    assert!(
        first
            .iter()
            .filter(|e| e.stream_id != s)
            .all(|e| e.grant.is_none()),
        "the account's own streams name no grant"
    );
    assert!(
        recipient
            .sync_subscribe_entries()
            .unwrap()
            .iter()
            .all(|e| e.stream_id != s),
        "nothing of the owner's reached the account's own op log"
    );

    tokio::time::sleep(Duration::from_secs(3)).await;
    let last = relay.lock().accepted.last().cloned().unwrap();
    let again = names(&last, s).expect("the resync names the share again");
    assert_eq!(again.grant, Some(GRANT_A));
    assert_eq!(
        again
            .cursors
            .iter()
            .map(|c| c.device_id)
            .collect::<Vec<_>>(),
        [owner_device],
        "the resync asks from the replica's cursor of the owner's device"
    );
    assert!(again.cursors[0].last_applied_seq > 0);
}

/// The relay refuses the `Subscribe` for one withdrawn grant: the driver
/// finds which share it was, records it, and reads the account's own
/// streams and the other share on the same session.
#[tokio::test(start_paused = true)]
async fn a_subscribe_refused_for_one_grant_drops_that_share_alone() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let owner = owner(da.path()).await;
    let recipient = open_arc(db.path()).await;
    let (gone, _) = shared_stream(&owner, &recipient, "Gone", GRANT_A).await;
    let (kept, envs) = shared_stream(&owner, &recipient, "Kept", GRANT_B).await;

    let relay: Relay = Arc::default();
    relay.lock().shared_ops.insert(kept, envs);
    relay.lock().withdrawn.insert(GRANT_A);
    let wake = Arc::new(Notify::new());
    let mut status = recipient.sync_status();
    recipient.start_sync(grant_factory(&relay, &wake)).unwrap();
    collect_until_live(&mut status).await;

    assert!(revoked(&recipient, gone), "the withdrawn share is recorded");
    assert!(!revoked(&recipient, kept), "and the other one is not");
    assert_eq!(
        titles(&recipient, &owner, kept),
        ["Kept: after", "Kept: before"]
    );
    let relay = relay.lock();
    assert_eq!(relay.connects, 1, "one session throughout");
    let last = relay.accepted.last().unwrap();
    assert!(names(last, gone).is_none());
    assert_eq!(names(last, kept).and_then(|e| e.grant), Some(GRANT_B));
    assert!(
        names(last, crate::engine::META_STREAM).is_some(),
        "the account's own streams are still subscribed"
    );
}

/// The relay ends the event stream with `RELAY_GRANT_REVOKED` when a grant
/// lapses mid-session. The session is kept, the share is recorded and left
/// out of the next `Subscribe`, and the driver does not park in `Stopped`.
#[tokio::test(start_paused = true)]
async fn a_grant_that_lapses_mid_session_ends_that_share_and_not_the_session() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let owner = owner(da.path()).await;
    let recipient = open_arc(db.path()).await;
    let (s, envs) = shared_stream(&owner, &recipient, "Garden", GRANT_A).await;

    let relay: Relay = Arc::default();
    relay.lock().shared_ops.insert(s, envs);
    let wake = Arc::new(Notify::new());
    let mut status = recipient.sync_status();
    recipient.start_sync(grant_factory(&relay, &wake)).unwrap();
    collect_until_live(&mut status).await;
    assert!(!revoked(&recipient, s));

    {
        let mut r = relay.lock();
        r.withdrawn.insert(GRANT_A);
        let close = ClosePayload {
            code: ErrorCode::RelayGrantRevoked,
            reason: "viewer grant withdrawn or expired".into(),
        };
        r.inbound
            .push_back(frame(MsgKind::Close, &close.encode().unwrap()));
    }
    wake.notify_one();
    timeout(Duration::from_secs(10), async {
        while !revoked(&recipient, s) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the lapsed share is recorded");

    {
        let relay = relay.lock();
        assert_eq!(relay.connects, 1, "the session was kept");
        assert!(relay.refused >= 1);
        assert!(names(relay.accepted.last().unwrap(), s).is_none());
    }
    match recipient.query(Query::SyncStatus).await.unwrap() {
        QueryResult::SyncStatus(st) => assert_ne!(st.state, SyncState::Stopped),
        other => panic!("expected sync status, got {other:?}"),
    }
    assert_eq!(
        titles(&recipient, &owner, s).len(),
        2,
        "what was read stays"
    );
}

/// A queued `Subscribe` (here the one a Stream created mid-session queues
/// ahead of its first batch) refused for a grant withdrawn since the last
/// one: the share is recorded, the own streams, the new one among them, stay
/// subscribed on the same session, and the batch queued behind the refused
/// `Subscribe` still goes out.
#[tokio::test(start_paused = true)]
async fn a_queued_subscribe_refused_for_a_grant_keeps_what_was_queued_behind_it() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let owner = owner(da.path()).await;
    let recipient = open_arc(db.path()).await;
    let (s, envs) = shared_stream(&owner, &recipient, "Garden", GRANT_A).await;

    let relay: Relay = Arc::default();
    relay.lock().shared_ops.insert(s, envs);
    let wake = Arc::new(Notify::new());
    let mut status = recipient.sync_status();
    recipient.start_sync(grant_factory(&relay, &wake)).unwrap();
    collect_until_live(&mut status).await;
    assert!(!revoked(&recipient, s));
    assert_eq!(relay.lock().refused, 0);

    // Withdrawn with no close: only the next `Subscribe` finds out.
    relay.lock().withdrawn.insert(GRANT_A);
    let mine = new_stream(&recipient, "Mine").await;
    task_in(&recipient, mine, "my own").await;
    timeout(Duration::from_secs(10), async {
        while !revoked(&recipient, s) || !relay.lock().batches.contains(mine.bytes()) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the share is recorded and the new stream's batch is sent");

    let relay = relay.lock();
    assert_eq!(relay.connects, 1, "one session throughout");
    assert!(relay.refused >= 1, "the queued `Subscribe` was refused");
    let last = relay.accepted.last().unwrap();
    assert!(names(last, s).is_none(), "the share is not named again");
    assert!(
        names(last, *mine.bytes()).is_some(),
        "the stream created mid-session is subscribed"
    );
    assert!(names(last, crate::engine::META_STREAM).is_some());
    assert!(last.iter().all(|e| e.grant.is_none()));
}

/// The session's first `Subscribe` refused for a reason that is no grant's
/// ends the session as the relay's refusal, as a refused `Hello` does: its
/// code is recorded for readers, and the reconnect waits out its
/// `Retry-After` rather than re-hitting the relay on the backoff schedule.
#[tokio::test(start_paused = true)]
async fn a_first_subscribe_refused_ends_the_session_as_that_refusal() {
    let db = tempfile::tempdir().unwrap();
    let recipient = open_arc(db.path()).await;
    let relay: Relay = Arc::default();
    relay.lock().refuse_with = Some((ErrorCode::RateLimited, Some(Duration::from_secs(5))));
    let wake = Arc::new(Notify::new());
    recipient.start_sync(grant_factory(&relay, &wake)).unwrap();
    timeout(Duration::from_secs(10), async {
        while recipient.sync_last_refusal().is_none() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the refusal is recorded");
    assert_eq!(
        recipient.sync_last_refusal(),
        Some(ErrorCode::RateLimited.as_str())
    );

    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(relay.lock().connects, 1, "inside the relay's Retry-After");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(relay.lock().connects >= 2, "and reconnected after it");
    match recipient.query(Query::SyncStatus).await.unwrap() {
        QueryResult::SyncStatus(st) => assert_ne!(st.state, SyncState::Stopped),
        other => panic!("expected sync status, got {other:?}"),
    }
}

/// A cursor gap on a shared Stream is the replica's: it is not handed to the
/// account's snapshot recovery, and the account's own sync is not latched
/// `Degraded` for it.
#[tokio::test(start_paused = true)]
async fn a_gap_on_a_shared_stream_does_not_degrade_the_accounts_sync() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let owner = owner(da.path()).await;
    let recipient = open_arc(db.path()).await;
    let (s, envs) = shared_stream(&owner, &recipient, "Garden", GRANT_A).await;

    let relay: Relay = Arc::default();
    relay.lock().shared_ops.insert(s, envs);
    relay.lock().gap_on_shared = true;
    let wake = Arc::new(Notify::new());
    let mut status = recipient.sync_status();
    recipient.start_sync(grant_factory(&relay, &wake)).unwrap();
    let seen = collect_until_live(&mut status).await;
    assert!(!seen.contains(&SyncState::Degraded), "{seen:?}");
    assert_eq!(titles(&recipient, &owner, s).len(), 2);
}

/// A cursor gap on a shared Stream the relay retains nothing of is caught
/// up from the owner's pinned record, read through the share's grant, into
/// the replica; the re-subscribe asks from the cursor the record raised, and
/// the account's own sync is never latched `Degraded`.
#[tokio::test(start_paused = true)]
async fn a_gap_on_a_shared_stream_is_caught_up_from_the_owners_snapshot() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let owner = owner(da.path()).await;
    let recipient = open_arc(db.path()).await;
    let (s, envs) = shared_stream(&owner, &recipient, "Garden", GRANT_A).await;
    owner.set_compaction_policy(crate::engine::CompactionPolicy {
        retention_ms: 0,
        known_device_window_ms: 1,
        snapshot_every_ms: 0,
        ..crate::engine::CompactionPolicy::default()
    });
    owner.compact_op_log().unwrap();
    let record = owner.stream_snapshot(s).unwrap().expect("a record");

    let relay: Relay = Arc::default();
    relay.lock().snapshots.insert(s, record);
    relay.lock().gap_on_shared = true;
    let wake = Arc::new(Notify::new());
    let mut status = recipient.sync_status();
    recipient.start_sync(grant_factory(&relay, &wake)).unwrap();
    let seen = collect_until_live(&mut status).await;
    assert!(!seen.contains(&SyncState::Degraded), "{seen:?}");

    assert_eq!(
        titles(&recipient, &owner, s),
        ["Garden: after", "Garden: before"],
        "the replica holds what the record states"
    );
    let relay = relay.lock();
    assert!(!relay.granted_reads.is_empty());
    assert!(relay.granted_reads.iter().all(|g| *g == GRANT_A));
    let last = relay.accepted.last().cloned().unwrap();
    let entry = names(&last, s).expect("the share is subscribed to again");
    assert_eq!(
        entry.cursors[0].last_applied_seq,
        u64::try_from(envs.len()).unwrap(),
        "from the frontier the record raised"
    );
}

/// The owner's record of `s`, written by compacting everything it holds.
fn owner_record(owner: &Core, s: [u8; 16]) -> Vec<u8> {
    owner.set_compaction_policy(crate::engine::CompactionPolicy {
        retention_ms: 0,
        known_device_window_ms: 1,
        snapshot_every_ms: 0,
        ..crate::engine::CompactionPolicy::default()
    });
    owner.compact_op_log().unwrap();
    owner.stream_snapshot(s).unwrap().expect("a record")
}

fn grant_transport(relay: &Relay) -> GrantTransport {
    GrantTransport {
        relay: Arc::clone(relay),
        wake: Arc::new(Notify::new()),
    }
}

/// A shared Stream's gap the owner pins no record for, or whose grant the
/// relay refuses on the pin read, fails with that reason and reads no blob.
#[tokio::test]
async fn a_shared_gap_with_no_pin_or_a_refused_grant_fails_with_its_reason() {
    use crate::snapshot_sync::{recover_shared, Recovery, TriedPins};
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let owner = owner(da.path()).await;
    let recipient = open_arc(db.path()).await;
    let (s, _) = shared_stream(&owner, &recipient, "Garden", GRANT_A).await;
    let relay: Relay = Arc::default();
    let granter = owner.identity_id();

    assert_eq!(
        recover_shared(
            &recipient,
            &mut grant_transport(&relay),
            granter,
            s,
            &mut TriedPins::new()
        )
        .await,
        Recovery::Failed("no_snapshot")
    );
    assert_eq!(relay.lock().granted_reads, [GRANT_A], "the pin alone");

    relay.lock().snapshots.insert(s, owner_record(&owner, s));
    relay.lock().withdrawn.insert(GRANT_A);
    assert_eq!(
        recover_shared(
            &recipient,
            &mut grant_transport(&relay),
            granter,
            s,
            &mut TriedPins::new()
        )
        .await,
        Recovery::Failed("grant_revoked")
    );
    assert_eq!(
        relay.lock().granted_reads,
        [GRANT_A, GRANT_A],
        "no blob is read past a refused pin"
    );
    assert!(titles(&recipient, &owner, s).is_empty());
}

/// A second gap on a shared Stream whose replica the session already caught
/// up from the owner's record is below that record: it is said, not fetched
/// again, and asks for no second re-subscribe.
#[tokio::test]
async fn a_second_shared_gap_in_a_session_is_not_fetched_again() {
    use crate::snapshot_sync::{recover_gaps, GapRecovery};
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let owner = owner(da.path()).await;
    let recipient = open_arc(db.path()).await;
    let (s, _) = shared_stream(&owner, &recipient, "Garden", GRANT_A).await;
    let relay: Relay = Arc::default();
    relay.lock().snapshots.insert(s, owner_record(&owner, s));
    let shared = SyncShared::new(broadcast::channel(8).0, 0);
    shared.set_granted([(s, owner.identity_id())]);
    let mut transport = grant_transport(&relay);
    let mut recovery = GapRecovery::default();
    let (mut sends, mut subscribed) = (Vec::new(), HashSet::new());

    recover_gaps(
        &recipient,
        &shared,
        &mut transport,
        &mut vec![s],
        &mut recovery,
        &mut sends,
        &mut subscribed,
    )
    .await;
    assert_eq!(
        titles(&recipient, &owner, s).len(),
        2,
        "the first is caught up"
    );
    assert_eq!(sends.len(), 1, "and re-subscribed");
    let reads = relay.lock().granted_reads.len();
    assert_eq!(reads, 3, "the pin, its blob and the end of it");

    recover_gaps(
        &recipient,
        &shared,
        &mut transport,
        &mut vec![s],
        &mut recovery,
        &mut sends,
        &mut subscribed,
    )
    .await;
    assert_eq!(
        relay.lock().granted_reads.len(),
        reads + 1,
        "the pin alone: the record is not fetched again"
    );
    assert_eq!(sends.len(), 1, "no second re-subscribe");
    assert_ne!(shared.current_state(), SyncState::Degraded);

    // The owner pins a newer record, and the replica is caught up from it in
    // the same session.
    task_in(
        &owner,
        sunrise_id::EntityRef::new(sunrise_id::EntityKind::Stream, s),
        "Garden: later",
    )
    .await;
    relay.lock().snapshots.insert(s, owner_record(&owner, s));
    recover_gaps(
        &recipient,
        &shared,
        &mut transport,
        &mut vec![s],
        &mut recovery,
        &mut sends,
        &mut subscribed,
    )
    .await;
    assert_eq!(titles(&recipient, &owner, s).len(), 3);
    assert_eq!(sends.len(), 2, "and re-subscribed");
}

/// An attachment of the owner's in a shared Stream has its bytes fetched by
/// the drain through the share's grant, and they read back through the share.
#[tokio::test(start_paused = true)]
async fn a_shared_attachments_bytes_are_fetched_through_its_grant() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let owner = owner(da.path()).await;
    let recipient = open_arc(db.path()).await;
    let s = new_stream(&owner, "Garden").await;
    let link = owner
        .share_stream(
            s,
            &recipient.identity_signing_pub(),
            recipient.identity_dh_pub(),
            None,
        )
        .unwrap();
    recipient
        .accept_share(&owner.identity_signing_pub(), &link, GRANT_A)
        .unwrap();
    task_in(&owner, s, "plant").await;
    let task = owner
        .query(crate::queries::Query::StreamTasks(s))
        .await
        .unwrap();
    let crate::queries::QueryResult::StreamTasks(tasks) = task else {
        panic!("tasks");
    };
    let att = owner
        .attach_file(
            tasks[0].id,
            "bed.txt".into(),
            "text/plain".into(),
            b"tomatoes",
        )
        .await
        .unwrap();
    let body =
        crate::test_support::sealed_chunks(&owner, &crate::blob_cache::BlobRef::original(&att))
            .concat();
    let envs = owner
        .sync_outbox_grouped(&HashSet::new())
        .unwrap()
        .into_iter()
        .filter(|(stream, _)| stream == s.bytes())
        .flat_map(|(_, ops)| ops.into_iter().map(|(_, env)| env))
        .collect();

    let relay: Relay = Arc::default();
    relay.lock().shared_ops.insert(*s.bytes(), envs);
    relay
        .lock()
        .blobs
        .insert(att.relay_blob_id().expect("a relay id"), body);
    let wake = Arc::new(Notify::new());
    let mut status = recipient.sync_status();
    recipient.start_sync(grant_factory(&relay, &wake)).unwrap();
    collect_until_live(&mut status).await;

    assert_eq!(
        recipient
            .shared_attachment_bytes(owner.identity_id(), *s.bytes(), att.id)
            .unwrap()
            .as_deref(),
        Some(&b"tomatoes"[..])
    );
    assert!(relay.lock().granted_reads.iter().all(|g| *g == GRANT_A));
}

/// A share whose Stream id is one the session already reads as the
/// account's own is left out of the set, so the relay never sees one id
/// twice.
#[tokio::test]
async fn a_share_with_the_id_of_an_own_stream_is_left_out() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let owner = owner(da.path()).await;
    let recipient = open_arc(db.path()).await;
    let (s, _) = shared_stream(&owner, &recipient, "Garden", GRANT_A).await;

    let set = SubscribeSet::of(&recipient, &HashSet::new()).unwrap();
    assert_eq!(set.shares.len(), 1);
    assert_eq!(set.shares[0].entry.grant, Some(GRANT_A));

    let set = SubscribeSet::of(&recipient, &HashSet::from([s])).unwrap();
    assert!(set.shares.is_empty(), "the share is left out");
    assert_eq!(names(&set.own, s).map(|e| e.grant), Some(None));
}

/// ADR-0083 §4: a shared Stream whose owner's record a newer build wrote is
/// named in the status, with its name and who shares it, and leaves the
/// account's own sync state as it was.
#[tokio::test]
async fn a_shared_stream_from_a_newer_build_is_named_and_latches_nothing() {
    use crate::snapshot_sync::{recover_gaps, GapRecovery};
    use ciborium::value::Value;
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let owner = owner(da.path()).await;
    let recipient = open_arc(db.path()).await;
    let (s, _) = shared_stream(&owner, &recipient, "Garden", GRANT_A).await;
    let record = owner_record(&owner, s);
    let newer = owner.resealed_snapshot(&record, |top| {
        for (k, v) in top.iter_mut() {
            if k.as_text() == Some("v") {
                *v = Value::Integer(99.into());
            }
        }
    });
    let relay: Relay = Arc::default();
    relay.lock().snapshots.insert(s, newer);
    let shared = recipient.sync_shared();
    shared.set_granted([(s, owner.identity_id())]);
    recover_gaps(
        &recipient,
        shared,
        &mut grant_transport(&relay),
        &mut vec![s],
        &mut GapRecovery::default(),
        &mut Vec::new(),
        &mut HashSet::new(),
    )
    .await;
    let crate::QueryResult::SyncStatus(status) =
        recipient.query(crate::Query::SyncStatus).await.unwrap()
    else {
        panic!("a sync status");
    };
    assert_eq!(
        status.needs_update,
        [crate::StreamNeedsUpdate {
            stream_id: s,
            granter_identity_id: Some(owner.identity_id()),
            name: Some("Garden".into()),
        }]
    );
    assert_ne!(status.state, SyncState::Degraded);
    assert!(!status.other_gaps);
    assert!(titles(&recipient, &owner, s).is_empty());
}
