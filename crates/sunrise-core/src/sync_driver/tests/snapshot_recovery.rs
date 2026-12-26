//! A snapshot record is the blob its pin names (issue #604).

mod repair;

use super::*;
use crate::core::{MetaRead, PinRead};
use crate::engine::{SnapshotRefusal, META_STREAM};
use crate::snapshot_sync::{GapRecovery, TriedPins};

/// This vault's own inbox snapshot record, written by compacting
/// everything it holds.
async fn own_inbox_record(core: &Core) -> Vec<u8> {
    core.submit(Command::CreateTask(TaskDraft {
        title: "In the record".into(),
        ..Default::default()
    }))
    .await
    .unwrap();
    core.set_compaction_policy(crate::engine::CompactionPolicy {
        retention_ms: 0,
        known_device_window_ms: 1,
        snapshot_every_ms: 0,
        ..crate::engine::CompactionPolicy::default()
    });
    core.compact_op_log().unwrap();
    core.stream_snapshot(sunrise_domain::INBOX_STREAM_BYTES)
        .unwrap()
        .expect("compaction wrote an inbox record")
}

fn serving(record: Vec<u8>, pinned_blob_id: Option<[u8; 16]>) -> ChannelTransport {
    let (mut t, _) = duplex();
    t.serves_snapshots = true;
    t.pinned = Some(record);
    t.pinned_blob_id = pinned_blob_id;
    t
}

/// A record whose bytes are not the blob the pin names is refused before
/// the engine sees it. The control serves the same record under its own
/// address, which reaches the engine and comes back `covered`.
#[tokio::test]
async fn a_snapshot_whose_bytes_are_not_the_pinned_blob_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_arc(dir.path()).await;
    let record = own_inbox_record(&core).await;
    let stream = sunrise_domain::INBOX_STREAM_BYTES;

    let mut honest = serving(record.clone(), None);
    assert_eq!(
        crate::snapshot_sync::recover(&core, &mut honest, stream, &mut TriedPins::new()).await,
        crate::snapshot_sync::Recovery::Failed("covered")
    );

    let mut wrong = crate::snapshot_sync::blob_id_of(&record);
    wrong[0] ^= 0x01;
    let mut mismatched = serving(record, Some(wrong));
    assert_eq!(
        crate::snapshot_sync::recover(&core, &mut mismatched, stream, &mut TriedPins::new()).await,
        crate::snapshot_sync::Recovery::Failed("rejected")
    );
}

/// `record` as a build whose `doc_state` this one does not know would write
/// it, or one whose record format it does not know.
fn newer_records(core: &Core, record: &[u8]) -> Vec<(&'static str, Vec<u8>)> {
    use ciborium::value::Value;
    let set = |top: &mut Vec<(Value, Value)>, name: &str, to: Value| {
        let slot = top.iter_mut().find(|(k, _)| k.as_text() == Some(name));
        slot.unwrap().1 = to;
    };
    let entity = Value::Map(vec![
        (Value::Text("id".into()), Value::Bytes(vec![7; 16])),
        (Value::Text("kind".into()), Value::Text("hologram".into())),
    ]);
    let mut format = record.to_vec();
    sunrise_cbor::magic::write_prefix(
        &mut format,
        sunrise_cbor::magic::MagicKind::Snapshot,
        crate::engine::SNAPSHOT_FORMAT_V + 1,
    );
    vec![
        ("record format", format),
        (
            "doc_state version",
            core.resealed_snapshot(record, |top| {
                set(top, "v", Value::Integer(99.into()));
            }),
        ),
        (
            "entity kind",
            core.resealed_snapshot(record, |top| {
                set(top, "entities", Value::Array(vec![entity]));
            }),
        ),
    ]
}

/// Another device of `writer`'s account, which holds none of its ops.
async fn behind(writer: &Core, dir: &Path) -> Core {
    behind_with(writer, dir, crate::sync_driver::DEFAULT_RESYNC_INTERVAL).await
}

/// [`behind`], re-subscribing every `resync`. Its clock is ahead of `writer`'s,
/// so that `own_inbox_record`'s one millisecond window leaves it the compactor
/// whatever it has read.
async fn behind_with(writer: &Core, dir: &Path, resync: Duration) -> Core {
    behind_at(writer, dir, resync, T0 + 60_000).await
}

/// [`behind_with`], on a clock that says `now_ms`.
async fn behind_at(writer: &Core, dir: &Path, resync: Duration, now_ms: u64) -> Core {
    let mut cfg = make_cfg(dir);
    cfg.clock = Arc::new(TestClock(now_ms));
    cfg.sync = Some(SyncConfig::new("ws://unused/sync").with_resync_interval(resync));
    behind_as(3, writer, cfg).await
}

/// [`make_cfg`], on `clock`, which the stamps follow too.
fn cfg_on(dir: &Path, clock: Arc<dyn Clock>) -> CoreConfig {
    let mut cfg = make_cfg(dir);
    cfg.hlc = Arc::new(crate::config::MonotonicHlc::new(Arc::clone(&clock)));
    cfg.clock = clock;
    cfg
}

/// Another device of `writer`'s account, whose keys `seed` makes.
async fn behind_as(seed: u8, writer: &Core, cfg: CoreConfig) -> Core {
    let payload = writer
        .pair_device_in_process("behind".into(), "test".into(), [seed; 32], [seed + 1; 32])
        .unwrap();
    Core::open(
        cfg,
        crate::Unlock::DevicePaired {
            root: sunrise_crypto::keys::VaultRootKey::from_bytes(payload.vault_root),
            paired: Some(Box::new(payload)),
        },
    )
    .await
    .unwrap()
}

/// ADR-0083 §4: a record a newer build wrote is refused whole, its stream is
/// named in the status rather than reported as lost for good, and the next
/// session asks again. A gap no update fills is still told apart.
#[tokio::test]
async fn a_newer_builds_snapshot_names_the_stream_that_needs_an_update() {
    use crate::snapshot_sync::recover_gaps;
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let writer = open_arc(dw.path()).await;
    let stream = sunrise_domain::INBOX_STREAM_BYTES;
    let core = behind(&writer, dir.path()).await;
    let record = own_inbox_record(&writer).await;
    let shared = core.sync_shared();
    let status = || async {
        match core.query(crate::Query::SyncStatus).await.unwrap() {
            crate::QueryResult::SyncStatus(s) => s,
            other => panic!("{other:?}"),
        }
    };
    let (mut sends, mut subscribed) = (Vec::new(), HashSet::new());
    for (what, record) in newer_records(&writer, &record) {
        let mut transport = serving(record, None);
        let mut recovery = GapRecovery::default();
        for _ in 0..2 {
            recover_gaps(
                &core,
                shared,
                &mut transport,
                &mut vec![stream],
                &mut recovery,
                &mut sends,
                &mut subscribed,
            )
            .await;
            let s = status().await;
            assert_eq!(s.state, SyncState::Degraded, "{what}");
            assert!(!s.other_gaps, "{what}");
            assert_eq!(s.needs_update.len(), 1, "{what}");
            assert_eq!(s.needs_update[0].stream_id, stream, "{what}");
            assert_eq!(s.needs_update[0].granter_identity_id, None, "{what}");
        }
        shared.reset_replay();
        shared.set_state(SyncState::CatchingUp);
        assert!(status().await.needs_update.is_empty(), "{what}");
    }
    assert!(sends.is_empty(), "nothing was applied to subscribe from");

    // The control: sealed again unchanged, the record applies.
    let same = writer.resealed_snapshot(&record, |_| {});
    assert_eq!(
        crate::snapshot_sync::recover(
            &core,
            &mut serving(same, None),
            stream,
            &mut TriedPins::new()
        )
        .await,
        crate::snapshot_sync::Recovery::Applied
    );

    // Another stream's gap that no record covers is not hidden by it.
    shared.mark_needs_update(stream, None);
    shared.mark_degraded();
    assert!(status().await.other_gaps);
}

/// A stream whose record was first deferred, here for its key, and is then
/// found to be a newer build's waits only for the update: `other_gaps` goes
/// back down once no other gap is open, though no record was applied. A
/// stream still deferred keeps it up, and so does a gap the relay named no
/// stream for.
#[tokio::test]
async fn a_deferred_stream_that_needs_an_update_is_not_reported_as_lost() {
    use crate::snapshot_sync::recover_gaps;
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let writer = open_arc(dw.path()).await;
    let core = behind(&writer, dir.path()).await;
    // Made after the pairing, so the other device holds no key of it.
    let made = writer
        .submit(Command::CreateStream(sunrise_domain::StreamDraft {
            name: "Later".into(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    writer
        .submit(Command::CreateTask(TaskDraft {
            title: "Not readable yet".into(),
            stream_id: Some(made),
            ..Default::default()
        }))
        .await
        .unwrap();
    let inbox = own_inbox_record(&writer).await;
    let sealed = writer.stream_snapshot(*made.bytes()).unwrap().unwrap();
    let (_, newer) = newer_records(&writer, &inbox).swap_remove(0);
    let shared = core.sync_shared();
    let (one, two) = (*made.bytes(), [0x2b; 16]);

    for unnamed in [false, true] {
        shared.reset_replay();
        shared.set_state(SyncState::CatchingUp);
        if unnamed {
            shared.mark_unnamed_gap();
        }
        let mut recovery = GapRecovery::default();
        let mut sends = Vec::new();
        // What the gaps found, and then `(needs_update, other_gaps)`.
        for (gaps, record, expected) in [
            (vec![one, two], &sealed, (0, true)),
            (vec![one], &newer, (1, true)),
            (vec![two], &newer, (2, unnamed)),
        ] {
            recover_gaps(
                &core,
                shared,
                &mut serving(record.clone(), None),
                &mut gaps.clone(),
                &mut recovery,
                &mut sends,
                &mut HashSet::new(),
            )
            .await;
            let (needs_update, other_gaps) = shared.gap_fields();
            assert_eq!((needs_update.len(), other_gaps), expected, "{gaps:?}");
            assert_eq!(shared.current_state(), SyncState::Degraded);
        }
        assert!(sends.is_empty(), "nothing was applied to subscribe from");
    }
}

/// A session's gap recovery over a relay whose pin a test changes, counting
/// what it fetched.
struct Gapped<'a> {
    core: &'a Core,
    recovery: GapRecovery,
    sends: Vec<crate::sync_driver::Outgoing>,
    transport: ChannelTransport,
}

impl<'a> Gapped<'a> {
    fn new(core: &'a Core, pinned: Option<Vec<u8>>) -> Self {
        let mut transport = serving(Vec::new(), None);
        transport.pinned = pinned;
        core.sync_shared().set_state(SyncState::CatchingUp);
        Self {
            core,
            recovery: GapRecovery::default(),
            sends: Vec::new(),
            transport,
        }
    }

    /// The relay reports a gap on `streams`. Returns whether the session
    /// re-subscribed.
    async fn gap(&mut self, streams: &[[u8; 16]]) -> bool {
        crate::snapshot_sync::recover_gaps(
            self.core,
            self.core.sync_shared(),
            &mut self.transport,
            &mut streams.to_vec(),
            &mut self.recovery,
            &mut self.sends,
            &mut HashSet::new(),
        )
        .await
    }

    /// The relay ends its replay of `stream`.
    fn caught_up(&mut self, stream: [u8; 16]) {
        self.recovery.replay_ended(self.core.sync_shared(), stream);
    }

    fn state(&self) -> SyncState {
        self.core.sync_shared().current_state()
    }
}

/// #1530: a gap whose record failed is not given up for the session. Each
/// report of it asks for the pin, a record already tried is not fetched
/// again, and one pinned since is, whatever the last attempt came to.
#[tokio::test]
async fn a_failed_gap_is_recovered_once_the_relay_pins_another_record() {
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let writer = open_arc(dw.path()).await;
    let stream = sunrise_domain::INBOX_STREAM_BYTES;
    let core = behind(&writer, dir.path()).await;
    let first = own_inbox_record(&writer).await;
    let (_, newer_build) = newer_records(&writer, &first).swap_remove(0);
    let second = own_inbox_record(&writer).await;
    // The first record's frontier under another blob id.
    let covered = writer.resealed_snapshot(&first, |doc| {
        doc.retain(|(k, _)| k.as_text() != Some("entities"));
    });
    let mut session = Gapped::new(&core, None);

    // (what is pinned, whether it applies, the blobs fetched so far)
    for (what, pinned, applies, fetched) in [
        ("no_snapshot", None, false, 0),
        (
            "rejected",
            Some(b"SR\x04\x00\x01not a record".to_vec()),
            false,
            1,
        ),
        ("a newer build's", Some(newer_build), false, 2),
        ("the first record", Some(first.clone()), true, 3),
        ("covered", Some(covered), false, 4),
        ("the second record", Some(second.clone()), true, 5),
    ] {
        session.transport.pinned = pinned;
        assert_eq!(session.gap(&[stream]).await, applies, "{what}");
        let state = if applies {
            SyncState::CatchingUp
        } else {
            SyncState::Degraded
        };
        assert_eq!(session.state(), state, "{what}");
        assert_eq!(session.transport.blob_fetches, fetched, "{what}");
        let needs_update = core.sync_shared().own_needs_update(&stream);
        assert_eq!(needs_update, what == "a newer build's", "{what}");

        // The same gap over the same pin: the record is not fetched again,
        // and one that applied is now known to be below what the relay keeps.
        for _ in 0..2 {
            assert!(!session.gap(&[stream]).await, "{what}");
            assert_eq!(session.state(), SyncState::Degraded, "{what}");
            assert_eq!(session.transport.blob_fetches, fetched, "{what}");
        }
    }
    assert_eq!(inbox_len(&core).await, 2);
    assert_eq!(
        session.sends.len(),
        2,
        "one re-subscribe per record applied"
    );
}

/// #1530: a gap that ordinary replay closes, here because the record's key
/// came or another device's ops did, is closed for the session too: a replay
/// that ends with no gap reported takes `Degraded` back, for a deferred stream
/// and for a failed one, and only once every gap has closed.
#[tokio::test]
async fn a_replay_without_a_gap_closes_the_gap() {
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let writer = open_arc(dw.path()).await;
    let core = behind(&writer, dir.path()).await;
    let made = writer
        .submit(Command::CreateStream(sunrise_domain::StreamDraft {
            name: "Later".into(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    writer
        .submit(Command::CreateTask(TaskDraft {
            title: "Not readable yet".into(),
            stream_id: Some(made),
            ..Default::default()
        }))
        .await
        .unwrap();
    own_inbox_record(&writer).await;
    let no_key = writer.stream_snapshot(*made.bytes()).unwrap().unwrap();
    let (deferred, failed) = (*made.bytes(), [0x2b; 16]);

    let mut session = Gapped::new(&core, Some(no_key));
    session.gap(&[deferred]).await;
    session.transport.pinned = None;
    session.gap(&[failed]).await;
    // The replays the gaps were reported in end, and close nothing.
    session.caught_up(deferred);
    session.caught_up(failed);
    assert_eq!(session.state(), SyncState::Degraded);

    session.caught_up(deferred);
    assert_eq!(session.state(), SyncState::Degraded, "one is still open");
    session.caught_up(failed);
    assert_eq!(session.state(), SyncState::CatchingUp);

    // A gap the relay named no stream for is closed by neither.
    core.sync_shared().mark_unnamed_gap();
    session.gap(&[failed]).await;
    session.caught_up(failed);
    session.caught_up(failed);
    assert_eq!(session.state(), SyncState::Degraded);
}

/// A relay that has evicted ops of the Inbox, and pins what a test tells it
/// to. As the SSE transport does, a `Subscribe` drops what was still to be
/// read of the replay before it.
#[derive(Default)]
struct EvictingRelay {
    inbound: VecDeque<Vec<u8>>,
    /// The device and `seq` through which the Inbox's ops are gone.
    evicted: Option<([u8; 16], u64)>,
    pinned: Option<Vec<u8>>,
    /// The stream `pinned` is of, where it is not the Inbox.
    pins: Option<[u8; 16]>,
    /// Never finish an Inbox replay.
    hold_inbox: bool,
    /// Do not report the Inbox's gap: it is still on its way.
    silent_gap: bool,
    /// A record another device pins while an upload is under way, and one it
    /// pins just before the pin that follows.
    raced: [Option<Vec<u8>>; 2],
    /// The chunks of each upload, whose id is its index here.
    uploads: Vec<Vec<u8>>,
    connects: u32,
    fetches: u32,
    /// How often a pin was read, and how many of `uploads` a test has counted.
    asks: u32,
    counted: usize,
}

impl EvictingRelay {
    fn pins(&self, stream: &[u8; 16]) -> bool {
        *stream == self.pins.unwrap_or(sunrise_domain::INBOX_STREAM_BYTES)
    }
}

struct EvictingTransport(Arc<parking_lot::Mutex<EvictingRelay>>);

#[async_trait]
impl Transport for EvictingTransport {
    async fn send_frame(&mut self, bytes: Vec<u8>) -> Result<(), TransportError> {
        let (h, payload) = decode_frame(&bytes).unwrap();
        let frame = |kind, payload: &[u8]| encode_frame(kind, FrameFlags::EMPTY, payload).unwrap();
        let mut relay = self.0.lock();
        match h.msg_kind {
            MsgKind::Hello => {
                let ack = HelloAck {
                    server_app_v: "evicting".into(),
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
                relay
                    .inbound
                    .retain(|f| decode_frame(f).unwrap().0.msg_kind == MsgKind::Ack);
                for entry in SubscribePayload::decode(&payload).unwrap().streams {
                    let inbox = entry.stream_id == sunrise_domain::INBOX_STREAM_BYTES;
                    let gapped = relay.evicted.is_some_and(|(device, through)| {
                        let held = entry.cursors.iter().find(|c| c.device_id == device);
                        inbox && held.map_or(0, |c| c.last_applied_seq) < through
                    });
                    if gapped && !relay.silent_gap {
                        let gap = ErrorPayload {
                            code: ErrorCode::SyncCursorGap,
                            reason: "evicted".into(),
                            stream_id: Some(entry.stream_id),
                        };
                        let gap = frame(MsgKind::Error, &gap.encode().unwrap());
                        relay.inbound.push_back(gap);
                    }
                    if inbox && relay.hold_inbox {
                        continue;
                    }
                    let stream_id = entry.stream_id;
                    let done = CaughtUpPayload { stream_id }.encode().unwrap();
                    relay.inbound.push_back(frame(MsgKind::StreamUpdate, &done));
                }
            }
            MsgKind::OpBatch => {
                let batch = OpBatchPayload::decode(&payload).unwrap();
                let ack = AckPayload {
                    batch_id: batch.batch_id,
                    stream_id: batch.stream_id,
                    server_first_seen_ms: T0,
                };
                let ack = frame(MsgKind::Ack, &ack.encode().unwrap());
                relay.inbound.push_back(ack);
            }
            _ => {}
        }
        Ok(())
    }

    async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        loop {
            if let Some(f) = self.0.lock().inbound.pop_front() {
                return Ok(Some(f));
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    async fn close(&mut self) -> Result<(), TransportError> {
        Ok(())
    }

    async fn snapshot_latest(
        &mut self,
        stream_id: &[u8; 16],
    ) -> Result<Option<sunrise_sync::SnapshotPin>, TransportError> {
        let mut relay = self.0.lock();
        relay.asks += 1;
        let record = relay.pinned.as_ref().filter(|_| relay.pins(stream_id));
        Ok(record.map(|r| sunrise_sync::SnapshotPin {
            blob_id: crate::snapshot_sync::blob_id_of(r),
            size_bytes: r.len() as u64,
        }))
    }

    async fn blob_fetch(&mut self, _: &[u8; 16]) -> Result<Option<Vec<u8>>, TransportError> {
        let mut relay = self.0.lock();
        relay.fetches += 1;
        Ok(relay.pinned.clone())
    }

    async fn blob_init(&mut self, _: &[u8; 16], _: u32, _: u64) -> Result<String, TransportError> {
        let mut relay = self.0.lock();
        relay.uploads.push(Vec::new());
        Ok((relay.uploads.len() - 1).to_string())
    }

    async fn blob_put_chunk(
        &mut self,
        upload: &str,
        _: u32,
        bytes: &[u8],
    ) -> Result<(), TransportError> {
        let upload: usize = upload.parse().unwrap();
        self.0.lock().uploads[upload].extend_from_slice(bytes);
        Ok(())
    }

    async fn blob_finalize(
        &mut self,
        upload: &str,
        _: &[u8; 32],
        chunks: &[[u8; 32]],
    ) -> Result<sunrise_sync::BlobCommit, TransportError> {
        let upload: usize = upload.parse().unwrap();
        let mut relay = self.0.lock();
        if let Some(theirs) = relay.raced[0].take() {
            relay.pinned = Some(theirs);
        }
        let bytes = &relay.uploads[upload];
        Ok(sunrise_sync::BlobCommit {
            blob_id: crate::snapshot_sync::blob_id_of(bytes),
            size_bytes: bytes.len() as u64,
            chunk_count: u32::try_from(chunks.len()).unwrap(),
        })
    }

    async fn snapshot_pin(
        &mut self,
        stream_id: &[u8; 16],
        blob_id: &[u8; 16],
        replaces: Option<&[u8; 16]>,
    ) -> Result<sunrise_sync::SnapshotPinned, TransportError> {
        let mut relay = self.0.lock();
        let named = |b: &&Vec<u8>| crate::snapshot_sync::blob_id_of(b) == *blob_id;
        let bytes = relay.uploads.iter().find(named).unwrap().clone();
        if relay.pins(stream_id) {
            if let Some(theirs) = relay.raced[1].take() {
                relay.pinned = Some(theirs);
            }
            let before = relay
                .pinned
                .as_deref()
                .map(crate::snapshot_sync::blob_id_of);
            if before.as_ref() != replaces {
                return Ok(sunrise_sync::SnapshotPinned::Superseded);
            }
            relay.pinned = Some(bytes);
        }
        Ok(sunrise_sync::SnapshotPinned::Pinned)
    }
}

/// A device behind `writer`, syncing with an [`EvictingRelay`] every 100 ms.
async fn syncing(
    writer: &Core,
    dir: &Path,
    relay: EvictingRelay,
) -> (Arc<Core>, Arc<parking_lot::Mutex<EvictingRelay>>) {
    let core = Arc::new(behind_with(writer, dir, Duration::from_millis(100)).await);
    let relay = Arc::new(parking_lot::Mutex::new(relay));
    connect(&core, &relay);
    (core, relay)
}

/// Start `core`'s sync with `relay`.
fn connect(core: &Arc<Core>, relay: &Arc<parking_lot::Mutex<EvictingRelay>>) {
    let served = Arc::clone(relay);
    let factory: TransportFactory = Arc::new(move |_: CredentialRead| {
        served.lock().connects += 1;
        let t = EvictingTransport(Arc::clone(&served));
        Box::pin(async move { Ok(Box::new(t) as BoxTransport) }) as ConnectFuture
    });
    core.start_sync(factory).unwrap();
}

/// #1530: the record a gap needs is pinned after the gap was reported, while
/// the session is `Degraded` or already `Live`. The same session catches up
/// from it, and is not `Live` again until the replay past the record's
/// frontier has ended.
#[tokio::test(start_paused = true)]
async fn a_record_pinned_later_is_applied_in_the_session_and_live_waits_for_the_tail() {
    let dw = tempfile::tempdir().unwrap();
    let writer = open_arc(dw.path()).await;
    let record = own_inbox_record(&writer).await;
    let evicted = Some((writer.device_id(), 1));
    for was in [SyncState::Degraded, SyncState::Live] {
        let dir = tempfile::tempdir().unwrap();
        let first = EvictingRelay {
            evicted: evicted.filter(|_| was == SyncState::Degraded),
            ..EvictingRelay::default()
        };
        let (core, relay) = syncing(&writer, dir.path(), first).await;
        wait_state(&core, was).await;
        assert_eq!(inbox_len(&core).await, 0);
        // Every stream has caught up once by now, the Inbox with its gap.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(sync_state(&core).await, was);

        {
            let mut relay = relay.lock();
            relay.evicted = evicted;
            relay.pinned = Some(record.clone());
            relay.hold_inbox = true;
        }
        wait_inbox_len(&core, 1).await;
        for _ in 0..10 {
            assert_eq!(sync_state(&core).await, SyncState::CatchingUp, "{was:?}");
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        relay.lock().hold_inbox = false;
        wait_state(&core, SyncState::Live).await;
        assert_eq!(relay.lock().connects, 1, "in the one session");
        core.shutdown().await;
    }
}

/// #1530: a device back from an absence, which elects itself compactor and has
/// a record of its own, ticks before it has read what it missed. Replacing the
/// pinned record would delete the relay's only copy of those ops, so it applies
/// that one and pins one that covers both, before any gap was reported.
#[tokio::test(start_paused = true)]
async fn a_returning_compactor_applies_a_record_that_covers_more_and_pins_both() {
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let writer = open_arc(dw.path()).await;
    let core = Arc::new(behind_with(&writer, dir.path(), Duration::from_millis(100)).await);
    let stale = own_inbox_record(&core).await;
    let record = own_inbox_record(&writer).await;
    let relay = Arc::new(parking_lot::Mutex::new(EvictingRelay {
        evicted: Some((writer.device_id(), 1)),
        pinned: Some(record.clone()),
        hold_inbox: true,
        silent_gap: true,
        ..EvictingRelay::default()
    }));
    connect(&core, &relay);
    // Several ticks pass, and no gap report arrives.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(inbox_len(&core).await, 2, "it read the record");
    assert_eq!(sync_state(&core).await, SyncState::CatchingUp);
    {
        let mut relay = relay.lock();
        assert_covers(relay.pinned.as_ref(), &[&record, &stale]);
        assert_eq!(relay.fetches, 1, "read once, and not on every tick");
        relay.hold_inbox = false;
        relay.silent_gap = false;
    }
    wait_state(&core, SyncState::Live).await;
    core.shutdown().await;
}

/// Assert that the relay pins a record that covers each of `records`.
#[track_caller]
fn assert_covers(pinned: Option<&Vec<u8>>, records: &[&Vec<u8>]) {
    for record in records {
        assert!(crate::engine::covers(pinned.unwrap(), record));
    }
}

/// `core`'s publish leg over an [`EvictingRelay`], one tick at a time.
struct Publisher<'a> {
    core: &'a Core,
    relay: Arc<parking_lot::Mutex<EvictingRelay>>,
    withheld: crate::snapshot_sync::Withheld,
}

impl<'a> Publisher<'a> {
    /// The relay pins `pinned`, and `core` runs as a process that has
    /// published nothing yet.
    fn new(core: &'a Core, pinned: Option<Vec<u8>>) -> Self {
        Self::of(core, sunrise_domain::INBOX_STREAM_BYTES, pinned)
    }

    /// [`Self::new`], where `pinned` is a record of `stream`.
    fn of(core: &'a Core, stream: [u8; 16], pinned: Option<Vec<u8>>) -> Self {
        core.note_snapshot_published(stream, [0; 16]);
        Self {
            core,
            relay: Arc::new(parking_lot::Mutex::new(EvictingRelay {
                pinned,
                pins: Some(stream),
                ..EvictingRelay::default()
            })),
            withheld: crate::snapshot_sync::Withheld::new(),
        }
    }

    /// One tick, in a session that has read `meta` of the vault-meta stream.
    /// Returns whether the vault learned anything.
    async fn tick(&mut self, meta: MetaRead) -> bool {
        let mut transport = EvictingTransport(Arc::clone(&self.relay));
        crate::snapshot_sync::publish(self.core, &mut transport, &mut self.withheld, meta).await
    }

    fn pinned(&self) -> Option<Vec<u8>> {
        self.relay.lock().pinned.clone()
    }

    fn fetches(&self) -> u32 {
        self.relay.lock().fetches
    }
}

/// The relay acknowledges everything `core` has written.
fn acknowledged(core: &Core) {
    let sent: Vec<[u8; 16]> = core
        .sync_outbox_grouped(&HashSet::new())
        .unwrap()
        .into_iter()
        .flat_map(|(_, ops)| ops.into_iter().map(|(id, _)| id))
        .collect();
    core.sync_mark_acked(&sent).unwrap();
}

/// `to` reads every vault-meta op `from` has written, whatever order they
/// arrive in.
async fn read_meta(from: &Core, to: &Core) {
    let mut ops: Vec<Vec<u8>> = from
        .sync_outbox_grouped(&HashSet::new())
        .unwrap()
        .into_iter()
        .filter(|(stream, _)| *stream == META_STREAM)
        .flat_map(|(_, ops)| ops.into_iter().map(|(_, envelope)| envelope))
        .collect();
    while !ops.is_empty() {
        let before = ops.len();
        let mut left = Vec::new();
        for envelope in ops {
            if to.apply_remote_all(&envelope).await.is_err() {
                left.push(envelope);
            }
        }
        assert!(left.len() < before, "{before} ops do not apply");
        ops = left;
    }
}

/// #1530: what a pinned record is replaced with. One this device can read is
/// read, unless its own covers it, and the new pin covers both. One no device
/// can ever learn from is replaced by the device's own.
#[tokio::test]
async fn a_pin_is_replaced_only_by_a_record_that_covers_what_it_teaches() {
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let writer = open_arc(dw.path()).await;
    let core = behind(&writer, dir.path()).await;
    let theirs = own_inbox_record(&writer).await;
    let meta = writer.stream_snapshot(META_STREAM).unwrap().unwrap();
    let older = own_inbox_record(&core).await;
    let own = own_inbox_record(&core).await;
    acknowledged(&core);
    // A member's, over a chain of this device's that is not the one it wrote.
    let me = core.device_id();
    let dt = tempfile::tempdir().unwrap();
    let every = crate::sync_driver::DEFAULT_RESYNC_INTERVAL;
    let third = behind_at(&writer, dt.path(), every, T0 + 120_000).await;
    third.apply_stream_snapshot(&older).unwrap();
    let both = own_inbox_record(&third).await;
    let other_history = third.reclaimed_snapshot(&both, 1, |device, _, root| {
        if *device == me {
            root[0] ^= 1;
        }
    });
    let mut forged = theirs.clone();
    *forged.last_mut().unwrap() ^= 1;

    // (what is pinned, whether it is fetched, whether the vault learns)
    for (what, pinned, fetches, learns) in [
        ("nothing", None, 0, false),
        ("its own older record", Some(older), 1, false),
        ("not a record", Some(b"not a record".to_vec()), 1, false),
        ("another stream's", Some(meta), 1, false),
        ("a bad signature", Some(forged), 1, false),
        ("another history", Some(other_history), 1, false),
        ("another device's ops", Some(theirs.clone()), 1, true),
    ] {
        let mut publisher = Publisher::new(&core, pinned.clone());
        assert_eq!(publisher.tick(MetaRead::Whole).await, learns, "{what}");
        let now = publisher.pinned();
        assert_eq!(now.as_ref() == Some(&own), !learns, "{what}");
        assert_covers(now.as_ref(), &[&own]);
        if learns {
            assert_covers(now.as_ref(), &[&theirs]);
        }
        for _ in 0..2 {
            assert!(!publisher.tick(MetaRead::Whole).await, "{what}");
        }
        assert_eq!(publisher.pinned(), now, "{what}");
        assert_eq!(publisher.fetches(), fetches, "{what}");
    }
    assert_eq!(inbox_len(&core).await, 3);
}

/// #1530: a revoked device's record counts for nothing, however far it says it
/// reaches, and whether or not this device holds the key it names. Its pin
/// stops the stream only until this device has read the whole vault-meta
/// stream, and looked once more.
#[tokio::test]
async fn a_revoked_writers_pin_is_replaced_however_far_it_claims_to_reach() {
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let core = open_arc(dir.path()).await;
    let writer = behind(&core, dw.path()).await;
    read_meta(&writer, &core).await;
    core.submit(Command::RevokeDevice {
        device_id: sunrise_id::EntityRef::new(sunrise_id::EntityKind::Device, writer.device_id()),
        reason: crate::RevokeReason::Lost,
    })
    .await
    .unwrap();
    let theirs = own_inbox_record(&writer).await;
    let own = own_inbox_record(&core).await;
    acknowledged(&core);
    for epoch in [1, 99] {
        let huge = writer.reclaimed_snapshot(&theirs, epoch, |_, seq, _| *seq = u64::MAX >> 2);
        let mut publisher = Publisher::new(&core, Some(huge.clone()));
        for meta in [MetaRead::Behind, MetaRead::Gapped, MetaRead::Gapped] {
            assert!(!publisher.tick(meta).await, "it taught nothing");
            assert_eq!(publisher.pinned(), Some(huge.clone()), "epoch {epoch}");
        }
        assert!(!publisher.tick(MetaRead::Whole).await);
        assert_eq!(publisher.pinned().as_ref(), Some(&own), "epoch {epoch}");
    }
}

/// #1530: a pin this device may come to read is kept, is not fetched again
/// while nothing has changed, and is read once its key has arrived. What was
/// withheld is published then, in a record that covers both.
#[tokio::test]
async fn a_pin_waiting_for_its_key_is_kept_until_the_key_arrives() {
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let writer = open_arc(dw.path()).await;
    let core = behind(&writer, dir.path()).await;
    // Away for a rotation of the Inbox's key, and for what was sealed since.
    rotate_inbox_key(&writer).await;
    let theirs = own_inbox_record(&writer).await;
    let own = own_inbox_record(&core).await;
    // The writer seals its keys to a device once it has read its cert.
    read_meta(&core, &writer).await;
    acknowledged(&core);

    let mut publisher = Publisher::new(&core, Some(theirs.clone()));
    for _ in 0..3 {
        assert!(!publisher.tick(MetaRead::Whole).await);
    }
    assert_eq!(publisher.pinned().as_ref(), Some(&theirs), "it is kept");
    assert_eq!(publisher.fetches(), 1);

    read_meta(&writer, &core).await;
    assert!(
        publisher.tick(MetaRead::Whole).await,
        "the key came with the ops"
    );
    assert_covers(publisher.pinned().as_ref(), &[&theirs, &own]);
    assert_eq!(publisher.fetches(), 2);
    assert_eq!(inbox_len(&core).await, 2);
}

/// #1530: a pin a newer build wrote is kept for as long as this build cannot
/// read it, and is fetched once.
#[tokio::test]
async fn a_newer_builds_pin_is_kept() {
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let writer = open_arc(dw.path()).await;
    let core = behind(&writer, dir.path()).await;
    let theirs = own_inbox_record(&writer).await;
    own_inbox_record(&core).await;
    acknowledged(&core);
    for (what, newer) in newer_records(&writer, &theirs) {
        let mut publisher = Publisher::new(&core, Some(newer.clone()));
        for _ in 0..3 {
            assert!(!publisher.tick(MetaRead::Whole).await, "{what}");
        }
        assert_eq!(publisher.pinned(), Some(newer), "{what}");
        assert_eq!(publisher.fetches(), 1, "{what}");
    }
}

/// #1530: a writer whose cert verifies under no identity here may be one an
/// identity this device has not heard of yet admitted, so its pin is kept until
/// the session has the whole vault-meta stream, and one look more. After that
/// it is a stranger's.
#[tokio::test]
async fn an_unverified_writers_pin_is_replaced_only_once_nothing_is_still_to_come() {
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let core = open_arc(dir.path()).await;
    let stranger = Core::open(
        make_cfg(dw.path()),
        Unlock::DevicePaired {
            root: VaultRootKey::from_bytes([0x77; 32]),
            paired: None,
        },
    )
    .await
    .unwrap();
    let theirs = own_inbox_record(&stranger).await;
    let own = own_inbox_record(&core).await;
    acknowledged(&core);
    assert_eq!(
        core.read_pinned_snapshot(&theirs).unwrap(),
        PinRead::Doubted {
            kind: SnapshotRefusal::Unverified,
            read: false
        }
    );

    // (how much of the vault-meta stream is here, whether the pin stands)
    let (behind, gapped, whole) = (MetaRead::Behind, MetaRead::Gapped, MetaRead::Whole);
    for (first, ticks) in [
        (behind, vec![(behind, true), (gapped, true), (whole, false)]),
        (whole, vec![(whole, true), (whole, false)]),
    ] {
        let looks = u32::try_from(ticks.len()).unwrap();
        let mut publisher = Publisher::new(&core, Some(theirs.clone()));
        for (n, (meta, stands)) in ticks.into_iter().enumerate() {
            publisher.tick(meta).await;
            let pinned = publisher.pinned();
            let expected = if stands { &theirs } else { &own };
            assert_eq!(pinned.as_ref(), Some(expected), "{first:?}, tick {n}");
        }
        assert_eq!(publisher.fetches(), looks);
    }
}

/// #1530: a record is not pinned while it covers an op of its writer's that the
/// relay has not acknowledged, such as the digest the same tick wrote. Were the
/// device never to return, no other could cover that record.
#[tokio::test]
async fn a_record_waits_for_the_relay_to_have_its_writers_own_ops() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_arc(dir.path()).await;
    own_inbox_record(&core).await;
    acknowledged(&core);
    // A tick: the digest is written, the record covers it, nothing is sent.
    assert!(core.sync_publish_due_digests() > 0);
    core.compact_op_log().unwrap();
    let record = core
        .stream_snapshot(sunrise_domain::INBOX_STREAM_BYTES)
        .unwrap()
        .unwrap();
    let mut publisher = Publisher::new(&core, None);
    publisher.tick(MetaRead::Whole).await;
    assert_eq!(publisher.pinned(), None);
    acknowledged(&core);
    publisher.tick(MetaRead::Whole).await;
    assert_eq!(publisher.pinned(), Some(record));
}

/// #1530: released builds do pin such a record. When its writer never returns,
/// its successor lacks the digest op and so does the relay, and the stream's
/// snapshots go on all the same: the successor learns the op from the record.
#[tokio::test]
async fn a_pin_that_covers_an_op_its_writer_never_sent_does_not_stop_the_stream() {
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let gone = open_arc(dw.path()).await;
    let core = behind(&gone, dir.path()).await;
    let sent = own_inbox_record(&gone).await;
    // `core` holds everything `gone` ever sent.
    core.apply_stream_snapshot(&sent).unwrap();
    assert!(gone.sync_publish_due_digests() > 0);
    gone.compact_op_log().unwrap();
    let pinned = gone
        .stream_snapshot(sunrise_domain::INBOX_STREAM_BYTES)
        .unwrap()
        .unwrap();

    let own = own_inbox_record(&core).await;
    assert!(!crate::engine::covers(&own, &pinned), "the digest op");
    acknowledged(&core);
    let mut publisher = Publisher::new(&core, Some(pinned.clone()));
    assert!(publisher.tick(MetaRead::Whole).await);
    assert_covers(publisher.pinned().as_ref(), &[&pinned, &own]);
}

/// #1530: a record another device pins during this one's upload, or between
/// its last look and its pin, is not deleted unread.
#[tokio::test]
async fn a_record_pinned_during_the_upload_is_read_and_not_replaced() {
    for at in 0..2 {
        let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let writer = open_arc(dw.path()).await;
        let core = behind(&writer, dir.path()).await;
        let theirs = own_inbox_record(&writer).await;
        let own = own_inbox_record(&core).await;
        acknowledged(&core);
        let mut publisher = Publisher::new(&core, None);
        publisher.relay.lock().raced[at] = Some(theirs.clone());
        assert!(publisher.tick(MetaRead::Whole).await, "race {at}");
        assert_covers(publisher.pinned().as_ref(), &[&theirs, &own]);
    }
}

/// #1530: a stream the vault no longer lists, here an empty one deleted while
/// the session is up, leaves the session's set with the re-subscribe that a
/// record asks for. The relay says nothing more of it, so a session that waited
/// for it would never be `Live` again.
#[tokio::test(start_paused = true)]
async fn a_session_does_not_wait_for_a_stream_it_no_longer_asks_for() {
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let writer = open_arc(dw.path()).await;
    let theirs = own_inbox_record(&writer).await;
    let core = Arc::new(behind_with(&writer, dir.path(), Duration::from_millis(100)).await);
    let made = core
        .submit(Command::CreateStream(sunrise_domain::StreamDraft {
            name: "Empty".into(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    let relay = Arc::new(parking_lot::Mutex::new(EvictingRelay::default()));
    connect(&core, &relay);
    wait_state(&core, SyncState::Live).await;
    core.submit(Command::DeleteStream {
        id: made,
        disposition: sunrise_domain::Disposition::Detach,
    })
    .await
    .unwrap();
    let listed = core.sync_subscribe_entries().unwrap();
    assert!(listed.iter().all(|e| e.stream_id != *made.bytes()));
    {
        let mut relay = relay.lock();
        relay.evicted = Some((writer.device_id(), 1));
        relay.pinned = Some(theirs);
    }
    wait_inbox_len(&core, 1).await;
    wait_state(&core, SyncState::Live).await;
    assert_eq!(relay.lock().connects, 1, "in the one session");
    core.shutdown().await;
}

/// #1530: a gap the relay stops reporting, because the ops came another way,
/// leaves the session `Live` rather than `Degraded` until the next one.
#[tokio::test(start_paused = true)]
async fn a_gap_the_relay_stops_reporting_does_not_leave_the_session_degraded() {
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let writer = open_arc(dw.path()).await;
    let gapped = EvictingRelay {
        evicted: Some((writer.device_id(), 1)),
        ..EvictingRelay::default()
    };
    let (core, relay) = syncing(&writer, dir.path(), gapped).await;
    wait_state(&core, SyncState::Degraded).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(sync_state(&core).await, SyncState::Degraded);
    relay.lock().evicted = None;
    wait_state(&core, SyncState::Live).await;
    assert_eq!(relay.lock().connects, 1, "in the one session");
}

/// A clock a test moves.
#[derive(Debug)]
struct SetClock(std::sync::atomic::AtomicU64);

impl SetClock {
    fn set(&self, now_ms: u64) {
        self.0.store(now_ms, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Clock for SetClock {
    fn now_ms(&self) -> u64 {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// What takes a revocation back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Undone {
    /// Its author withdraws it (ADR-0056).
    Withdrawn,
    /// Another device revokes its author (ADR-0041).
    Unwound,
}

/// A device that has read a revocation, and not yet what takes it back.
struct Revoked {
    /// The device that is behind. It holds a record of its own.
    core: Core,
    /// The device that was revoked, and is a member again: the account's first,
    /// which reads the account's key bundle.
    writer: Arc<Core>,
    /// The device that revoked it, and one more. Between them they have every
    /// op of it.
    revoker: Core,
    third: Core,
    /// The key envelopes behind a revocation that unwound `revoker`'s, for the
    /// epochs `writer` seals under since.
    envelopes: Vec<Vec<u8>>,
    /// The one clock all four read.
    clock: Arc<SetClock>,
    _dirs: [tempfile::TempDir; 4],
}

fn device_ref(core: &Core) -> sunrise_id::EntityRef {
    sunrise_id::EntityRef::new(sunrise_id::EntityKind::Device, core.device_id())
}

async fn revoke(by: &Core, whom: &Core) {
    by.submit(Command::RevokeDevice {
        device_id: device_ref(whom),
        reason: crate::RevokeReason::Lost,
    })
    .await
    .unwrap();
}

/// `core` has read that `writer` is revoked, and `writer` alone that it is not
/// any more.
async fn revoked(undone: Undone) -> Revoked {
    let dirs = [(); 4].map(|()| tempfile::tempdir().unwrap());
    let clock = Arc::new(SetClock(T0.into()));
    let cfg = cfg_on(dirs[0].path(), clock.clone());
    let root = VaultRootKey::from_bytes(ROOT);
    let writer = Core::open(cfg, Unlock::DevicePaired { root, paired: None });
    let writer = Arc::new(writer.await.unwrap());
    let other = |seed, dir: &tempfile::TempDir| {
        let (writer, cfg) = (Arc::clone(&writer), cfg_on(dir.path(), clock.clone()));
        async move { behind_as(seed, &writer, cfg).await }
    };
    let core = other(3, &dirs[1]).await;
    let revoker = other(5, &dirs[2]).await;
    let third = other(7, &dirs[3]).await;
    let all = [&core, &*writer, &revoker, &third];
    for from in all {
        for to in all
            .into_iter()
            .filter(|to| to.device_id() != from.device_id())
        {
            read_meta(from, to).await;
        }
    }
    revoke(&revoker, &writer).await;
    read_meta(&revoker, &core).await;
    read_meta(&revoker, &third).await;
    let mut envelopes = Vec::new();
    match undone {
        Undone::Withdrawn => {
            let device_id = device_ref(&writer);
            revoker
                .submit(Command::WithdrawRevocation { device_id })
                .await
                .unwrap();
        }
        Undone::Unwound => {
            let before = third.own_ops("key.envelope").len();
            revoke(&third, &revoker).await;
            envelopes = third.own_ops("key.envelope").split_off(before);
        }
    }
    // The epochs minted while it was revoked, which the ops after them are
    // sealed under.
    read_meta(&revoker, &third).await;
    let plan = third.key_bundle_plan().unwrap().unwrap();
    writer
        .apply_key_bundle(&third.seal_key_bundle(&plan).unwrap())
        .unwrap();
    read_meta(&revoker, &writer).await;
    read_meta(&third, &writer).await;
    Revoked {
        core,
        writer,
        revoker,
        third,
        envelopes,
        clock,
        _dirs: dirs,
    }
}

impl Revoked {
    /// `core` reads the rest of the vault-meta stream.
    async fn read_the_rest(&self) {
        read_meta(&self.revoker, &self.core).await;
        read_meta(&self.third, &self.core).await;
    }

    /// `core` reads the key envelopes, which are all of it the relay still has.
    async fn read_the_tail(&self) {
        for envelope in &self.envelopes {
            self.core.apply_remote_all(envelope).await.unwrap();
        }
    }

    /// [`own_inbox_record`], once the devices `core` has heard from have been
    /// silent for longer than its window, so that it is the compactor.
    async fn record(&self, core: &Core) -> Vec<u8> {
        self.clock.set(self.clock.now_ms() + 10_000);
        own_inbox_record(core).await
    }

    /// The vault-meta records of `writer` and of `core`.
    async fn meta_records(&self) -> (Vec<u8>, Vec<u8>) {
        self.record(&self.writer).await;
        self.record(&self.core).await;
        acknowledged(&self.core);
        let record = |core: &Core| core.stream_snapshot(META_STREAM).unwrap().unwrap();
        (record(&self.writer), record(&self.core))
    }
}

/// #1530: a revocation can be withdrawn or unwound, so a device behind on the
/// vault-meta stream keeps the pin of a writer it holds as revoked. Here it
/// then reads what takes the revocation back, and the record it would have
/// deleted is applied.
#[tokio::test]
async fn a_revoked_writers_pin_is_kept_until_no_op_can_take_the_revocation_back() {
    for undone in [Undone::Withdrawn, Undone::Unwound] {
        let it = revoked(undone).await;
        let theirs = it.record(&it.writer).await;
        let own = it.record(&it.core).await;
        acknowledged(&it.core);
        let mut publisher = Publisher::new(&it.core, Some(theirs.clone()));
        for meta in [
            MetaRead::Behind,
            MetaRead::Behind,
            MetaRead::Gapped,
            MetaRead::Gapped,
        ] {
            assert!(!publisher.tick(meta).await, "{undone:?}");
            assert_eq!(publisher.pinned().as_ref(), Some(&theirs), "{undone:?}");
        }
        assert_eq!(publisher.fetches(), 2, "again for each thing that changed");

        it.read_the_rest().await;
        assert!(publisher.tick(MetaRead::Whole).await, "{undone:?}");
        assert_covers(publisher.pinned().as_ref(), &[&theirs, &own]);
        assert_eq!(inbox_len(&it.core).await, 2, "{undone:?}");
    }
}

/// #1530: an op of the vault-meta stream that waits here for its key can be the
/// one that takes a revocation back, however far the relay has replayed.
#[tokio::test]
async fn a_revoked_writers_pin_is_kept_while_a_vault_meta_op_waits_here() {
    let it = revoked(Undone::Withdrawn).await;
    let theirs = it.record(&it.writer).await;
    it.record(&it.core).await;
    acknowledged(&it.core);
    // Sealed under an epoch whose key envelope has not been delivered.
    it.revoker
        .submit(Command::RotateStreamKey {
            stream: sunrise_id::EntityRef::new(sunrise_id::EntityKind::Stream, META_STREAM),
        })
        .await
        .unwrap();
    it.revoker
        .submit(Command::CreateStream(sunrise_domain::StreamDraft {
            name: "Later".into(),
            ..Default::default()
        }))
        .await
        .unwrap();
    let last = unsent(&it.revoker, META_STREAM).pop().unwrap();
    assert!(it.core.apply_remote_all(&last).await.unwrap().is_empty());

    let mut publisher = Publisher::new(&it.core, Some(theirs.clone()));
    for _ in 0..3 {
        assert!(!publisher.tick(MetaRead::Whole).await);
        assert_eq!(publisher.pinned().as_ref(), Some(&theirs), "it is kept");
    }
    it.read_the_rest().await;
    assert!(publisher.tick(MetaRead::Whole).await);
    assert_covers(publisher.pinned().as_ref(), &[&theirs]);
}

/// #1530: what takes a revocation back is in the vault-meta stream's own pinned
/// record, by the very writer it reinstates, and nowhere else on the relay. The
/// device that is behind reads it there, whether it is the one to replace the
/// record or is only catching up from it.
#[tokio::test]
async fn a_vault_meta_pin_that_carries_its_writers_withdrawal_is_read() {
    for undone in [Undone::Withdrawn, Undone::Unwound] {
        let it = revoked(undone).await;
        let (theirs, own) = it.meta_records().await;
        it.read_the_tail().await;
        let mut publisher = Publisher::of(&it.core, META_STREAM, Some(theirs.clone()));
        let learned = publisher.tick(MetaRead::Gapped).await;
        assert!(learned, "{undone:?}");
        // Reading it can have this device say something of its own, which the
        // relay has before a record that covers it is pinned.
        acknowledged(&it.core);
        publisher.tick(MetaRead::Whole).await;
        assert_covers(publisher.pinned().as_ref(), &[&theirs, &own]);

        let it = revoked(undone).await;
        let (theirs, _) = it.meta_records().await;
        it.read_the_tail().await;
        let inbox = it.record(&it.writer).await;
        let mut tried = TriedPins::new();
        assert_eq!(
            crate::snapshot_sync::recover(
                &it.core,
                &mut serving(inbox.clone(), None),
                sunrise_domain::INBOX_STREAM_BYTES,
                &mut tried,
            )
            .await,
            crate::snapshot_sync::Recovery::Deferred("revoked_writer"),
            "the Inbox's record waits for the vault-meta stream's"
        );
        tried.clear();
        for (stream, record) in [
            (META_STREAM, theirs),
            (sunrise_domain::INBOX_STREAM_BYTES, inbox),
        ] {
            let mut relay = serving(record, None);
            assert_eq!(
                crate::snapshot_sync::recover(&it.core, &mut relay, stream, &mut tried).await,
                crate::snapshot_sync::Recovery::Applied,
                "{undone:?}"
            );
        }
    }
}

/// #1530: the vault-meta stream has a gap, its pin is by a writer that stays
/// revoked, and only that pin could have said otherwise. What it carries is
/// read, and then it is replaced: this device does not wait for the gap to
/// close, which that record would have had to do.
#[tokio::test]
async fn a_vault_meta_pin_by_a_revoked_writer_is_replaced_once_what_it_carries_is_read() {
    let it = revoked(Undone::Withdrawn).await;
    it.read_the_rest().await;
    // Revoked again, which `writer` has not read.
    revoke(&it.revoker, &it.writer).await;
    read_meta(&it.revoker, &it.core).await;
    // Key envelopes of a third device that `writer`'s record carries, and that
    // `core` finds nowhere else.
    rotate_inbox_key(&it.third).await;
    read_meta(&it.third, &it.writer).await;
    let (theirs, own) = it.meta_records().await;
    let holds = || it.core.pin_readiness(MetaRead::Whole).unwrap();
    let before = holds();

    let unreadable = it.writer.reclaimed_snapshot(&theirs, 99, |_, _, _| {});
    let mut publisher = Publisher::of(&it.core, META_STREAM, Some(unreadable.clone()));
    for _ in 0..3 {
        publisher.tick(MetaRead::Gapped).await;
        assert_eq!(publisher.pinned().as_ref(), Some(&unreadable), "unread");
    }
    assert_eq!(holds(), before);

    let mut publisher = Publisher::of(&it.core, META_STREAM, Some(theirs.clone()));
    publisher.tick(MetaRead::Behind).await;
    assert_ne!(holds(), before, "read, on its author's signature");
    assert_eq!(
        it.core.read_pinned_snapshot(&theirs).unwrap(),
        PinRead::Doubted {
            kind: SnapshotRefusal::RevokedWriter,
            read: true
        }
    );
    publisher.tick(MetaRead::Behind).await;
    assert_eq!(
        publisher.pinned().as_ref(),
        Some(&theirs),
        "more is to come"
    );
    publisher.tick(MetaRead::Gapped).await;
    assert_eq!(publisher.pinned().as_ref(), Some(&own));
}

/// #1530: the identity that admitted the writer of the vault-meta stream's
/// pinned record is in that record, and nowhere else the relay still has.
#[tokio::test]
async fn a_vault_meta_pin_that_carries_the_identity_that_admitted_its_writer_is_read() {
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let founder = open_arc(dirs[0].path()).await;
    let core = behind(&founder, dirs[1].path()).await;
    read_meta(&core, &founder).await;
    founder
        .submit(Command::RotateIdentity {
            keep_recovery_code: true,
        })
        .await
        .unwrap();
    let mut cfg = make_cfg(dirs[2].path());
    cfg.clock = Arc::new(TestClock(T0 + 120_000));
    let writer = behind_as(5, &founder, cfg).await;
    read_meta(&founder, &writer).await;
    let inbox = own_inbox_record(&writer).await;
    let meta = writer.stream_snapshot(META_STREAM).unwrap().unwrap();
    assert_eq!(
        core.read_pinned_snapshot(&inbox).unwrap(),
        PinRead::Doubted {
            kind: SnapshotRefusal::Unverified,
            read: false
        },
        "an identity it has not heard of"
    );
    assert_eq!(core.read_pinned_snapshot(&meta).unwrap(), PinRead::Applied);
    assert_eq!(core.read_pinned_snapshot(&inbox).unwrap(), PinRead::Applied);
}

/// #1530: a pin whose stamps are ahead of this device's clock is kept, is read
/// again when the hour changes and not before, and applies once the clock has
/// come far enough.
#[tokio::test]
async fn a_pin_ahead_of_the_clock_is_read_again_on_the_hour() {
    const MINUTE: u64 = 60_000;
    let (df, da, dir) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let founder = open_arc(df.path()).await;
    // On the hour, so that each step below says which hour it is in.
    let hour = (T0 / (60 * MINUTE) + 1) * 60 * MINUTE;
    let clock = Arc::new(SetClock(hour.into()));
    let core = behind_as(5, &founder, cfg_on(dir.path(), clock.clone())).await;
    let later = Arc::new(TestClock(hour + 90 * MINUTE));
    let ahead = behind_as(3, &founder, cfg_on(da.path(), later)).await;
    let theirs = own_inbox_record(&ahead).await;
    let own = own_inbox_record(&core).await;
    acknowledged(&core);
    let mut publisher = Publisher::new(&core, Some(theirs.clone()));
    // (minutes past the hour, how often the pin has been read)
    for (at, fetches) in [(0, 1), (10, 1), (59, 1), (60, 2), (80, 2)] {
        clock.set(hour + at * MINUTE);
        assert!(!publisher.tick(MetaRead::Whole).await, "at {at}");
        assert_eq!(publisher.pinned().as_ref(), Some(&theirs), "at {at}");
        assert_eq!(publisher.fetches(), fetches, "at {at}");
    }
    clock.set(hour + 120 * MINUTE);
    assert!(publisher.tick(MetaRead::Whole).await);
    assert_covers(publisher.pinned().as_ref(), &[&theirs, &own]);
}

/// #1530: this device read the pin, and holds an op above a gap, so no record
/// states what it holds. It publishes nothing until the gap has closed.
#[tokio::test]
async fn nothing_is_published_over_a_pin_while_this_device_holds_an_op_above_a_gap() {
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let writer = open_arc(dw.path()).await;
    let core = behind(&writer, dir.path()).await;
    let theirs = own_inbox_record(&writer).await;
    read_meta(&writer, &core).await;
    let own = own_inbox_record(&core).await;
    acknowledged(&core);
    for title in ["The gap", "Above it"] {
        let draft = TaskDraft {
            title: title.into(),
            ..Default::default()
        };
        writer.submit(Command::CreateTask(draft)).await.unwrap();
    }
    let mut ops = unsent(&writer, sunrise_domain::INBOX_STREAM_BYTES);
    let above = ops.pop().unwrap();
    let gap = ops.pop().unwrap();
    core.apply_remote_all(&above).await.unwrap();

    let mut publisher = Publisher::new(&core, Some(theirs.clone()));
    assert!(publisher.tick(MetaRead::Whole).await, "it read the pin");
    for _ in 0..3 {
        assert!(!publisher.tick(MetaRead::Whole).await);
        assert_eq!(publisher.pinned().as_ref(), Some(&theirs));
    }
    assert_eq!(publisher.fetches(), 1);

    core.apply_remote_all(&gap).await.unwrap();
    let later = own_inbox_record(&core).await;
    acknowledged(&core);
    publisher.tick(MetaRead::Whole).await;
    assert_eq!(publisher.pinned().as_ref(), Some(&later));
    assert_covers(Some(&later), &[&theirs, &own]);
}

/// #1530: a pin that carries an op the receive path refuses, here one that is
/// not signed by its author, is refused for that op. It stays until this device
/// has read the whole vault-meta stream, and looked once more.
#[tokio::test]
async fn a_pin_that_carries_a_refused_op_is_replaced_on_the_second_look() {
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let writer = open_arc(dw.path()).await;
    let core = behind(&writer, dir.path()).await;
    let theirs = own_inbox_record(&writer).await;
    read_meta(&writer, &core).await;
    let mut damaged = unsent(&writer, sunrise_domain::INBOX_STREAM_BYTES).remove(0);
    let sig = sunrise_crypto::decode_envelope(&damaged).unwrap().sig;
    let at = damaged.windows(64).position(|w| *w == sig).unwrap();
    damaged[at] ^= 1;
    let theirs = writer.retaining_snapshot(&theirs, damaged);
    let own = own_inbox_record(&core).await;
    acknowledged(&core);
    let doubted = PinRead::Doubted {
        kind: SnapshotRefusal::Unverified,
        read: false,
    };
    assert_eq!(core.read_pinned_snapshot(&theirs).unwrap(), doubted);
    let mut publisher = Publisher::new(&core, Some(theirs.clone()));
    for meta in [MetaRead::Behind, MetaRead::Gapped] {
        assert!(!publisher.tick(meta).await);
        assert_eq!(publisher.pinned().as_ref(), Some(&theirs), "{meta:?}");
    }
    assert!(!publisher.tick(MetaRead::Whole).await);
    assert_eq!(publisher.pinned().as_ref(), Some(&own));
}

/// `core` makes a Stream, which is an op of the vault-meta stream.
async fn make_stream(core: &Core) {
    core.submit(Command::CreateStream(sunrise_domain::StreamDraft {
        name: "Later".into(),
        ..Default::default()
    }))
    .await
    .unwrap();
}

/// #1530, #1555: an op of the vault-meta stream that is refused for something
/// still to come is not kept, so the session has not read that stream until the
/// relay replays it and none is. One that is damaged never applies, and one of
/// another stream says nothing about this one.
#[tokio::test]
async fn a_vault_meta_op_that_may_apply_later_leaves_the_stream_unread() {
    use crate::core::CoreError;
    use crate::engine::EngineError;
    let dirs = [(); 4].map(|()| tempfile::tempdir().unwrap());
    let founder = open_arc(dirs[0].path()).await;
    let core = behind(&founder, dirs[1].path()).await;
    read_meta(&founder, &core).await;

    let ahead = Arc::new(TestClock(T0 + 60 * 60_000));
    let ahead = behind_as(5, &founder, cfg_on(dirs[2].path(), ahead)).await;
    make_stream(&ahead).await;
    let its_ops = unsent(&ahead, META_STREAM);
    let mut damaged = unsent(&founder, META_STREAM).remove(0);
    let sig = sunrise_crypto::decode_envelope(&damaged).unwrap().sig;
    let at = damaged.windows(64).position(|w| *w == sig).unwrap();
    damaged[at] ^= 1;
    // Admitted by an identity `core` has not heard of.
    founder
        .submit(Command::RotateIdentity {
            keep_recovery_code: true,
        })
        .await
        .unwrap();
    let admitted = behind_as(7, &founder, make_cfg(dirs[3].path())).await;
    make_stream(&admitted).await;
    let cert = unsent(&admitted, META_STREAM).remove(0);

    // (what, the op, the refusal where the receive path is not to be asked)
    let busy = || rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(5), None);
    let refusals = [
        ("no cert of its author", its_ops.last().unwrap(), None),
        ("a cert under a later identity", &cert, None),
        (
            "no key that opens it",
            &its_ops[0],
            Some(CoreError::Engine(EngineError::RemoteOpWrongKey)),
        ),
        (
            "a failure of this vault's storage",
            &its_ops[0],
            Some(CoreError::Engine(EngineError::Sqlite(busy()))),
        ),
        (
            "one the core reports",
            &its_ops[0],
            Some(CoreError::Sqlite(busy())),
        ),
        ("a closed vault", &its_ops[0], Some(CoreError::Closed)),
        (
            "a failure of another kind",
            &its_ops[0],
            Some(CoreError::Engine(EngineError::Keychain("locked".into()))),
        ),
    ];
    let refused = |op: &Vec<u8>| {
        let (core, op) = (&core, op.clone());
        async move { core.apply_remote_all(&op).await.unwrap_err() }
    };
    let shared = SyncShared::new(broadcast::channel(8).0, 0);
    let mut recovery = GapRecovery::default();
    assert_eq!(recovery.meta_read(&shared, false), MetaRead::Behind);
    assert_eq!(recovery.meta_read(&shared, true), MetaRead::Whole);
    for (what, op, e) in refusals {
        let e = match e {
            Some(e) => e,
            None => refused(op).await,
        };
        recovery.op_refused(&core, &sunrise_domain::INBOX_STREAM_BYTES, op, &e);
        assert_eq!(recovery.meta_read(&shared, true), MetaRead::Whole, "{what}");
        recovery.op_refused(&core, &META_STREAM, op, &e);
        recovery.replay_ended(&shared, META_STREAM);
        assert_eq!(
            recovery.meta_read(&shared, true),
            MetaRead::Unread,
            "{what}: {e}"
        );
        recovery.replay_ended(&shared, META_STREAM);
        assert_eq!(recovery.meta_read(&shared, true), MetaRead::Whole, "{what}");
    }

    let e = refused(&damaged).await;
    recovery.op_refused(&core, &META_STREAM, &damaged, &e);
    assert_eq!(recovery.meta_read(&shared, true), MetaRead::Whole, "{e}");
    shared.mark_unnamed_gap();
    assert_eq!(recovery.meta_read(&shared, true), MetaRead::Gapped);
}

/// #1555: an op of the vault-meta stream stamped further ahead than a clock may
/// be is unread until the time has come.
#[tokio::test]
async fn a_vault_meta_op_ahead_of_the_clock_leaves_the_stream_unread() {
    let (df, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let clock = Arc::new(SetClock(T0.into()));
    let founder = Core::open(
        cfg_on(df.path(), clock.clone()),
        Unlock::DevicePaired {
            root: VaultRootKey::from_bytes(ROOT),
            paired: None,
        },
    )
    .await
    .unwrap();
    let core = behind(&founder, dir.path()).await;
    read_meta(&founder, &core).await;
    clock.set(T0 + 60 * 60_000);
    make_stream(&founder).await;
    let op = unsent(&founder, META_STREAM).pop().unwrap();
    let e = core.apply_remote_all(&op).await.unwrap_err();
    let shared = SyncShared::new(broadcast::channel(8).0, 0);
    let mut recovery = GapRecovery::default();
    recovery.op_refused(&core, &META_STREAM, &op, &e);
    assert_eq!(recovery.meta_read(&shared, true), MetaRead::Unread, "{e}");
}

/// `core`'s ops of `stream` the relay does not have yet, oldest first.
fn unsent(core: &Core, stream: [u8; 16]) -> Vec<Vec<u8>> {
    let mut ops: Vec<Vec<u8>> = core
        .sync_outbox_grouped(&HashSet::new())
        .unwrap()
        .into_iter()
        .filter(|(s, _)| *s == stream)
        .flat_map(|(_, ops)| ops.into_iter().map(|(_, envelope)| envelope))
        .collect();
    ops.sort_by_key(|envelope| sunrise_crypto::decode_envelope(envelope).unwrap().seq);
    ops
}

/// Mint `core` a new epoch of the key the Inbox is sealed under.
async fn rotate_inbox_key(core: &Core) {
    core.submit(Command::RotateStreamKey {
        stream: sunrise_id::EntityRef::new(
            sunrise_id::EntityKind::Stream,
            sunrise_domain::PRIVATE_DOMAIN_BYTES,
        ),
    })
    .await
    .unwrap();
}

/// #1530: two devices minted one epoch, and this one does not hold the other's
/// key yet. A record that carries an op sealed under it is kept until it does,
/// however often it is looked at.
#[tokio::test]
async fn a_pin_that_carries_an_op_no_held_key_opens_is_kept_until_one_does() {
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let writer = open_arc(dw.path()).await;
    let core = behind(&writer, dir.path()).await;
    let theirs = own_inbox_record(&writer).await;
    read_meta(&writer, &core).await;
    rotate_inbox_key(&writer).await;
    own_inbox_record(&writer).await;
    let sealed = unsent(&writer, sunrise_domain::INBOX_STREAM_BYTES);
    let theirs = writer.retaining_snapshot(&theirs, sealed.last().unwrap().clone());

    rotate_inbox_key(&core).await;
    let own = own_inbox_record(&core).await;
    // The writer seals its keys to a device once it has read its cert.
    read_meta(&core, &writer).await;
    acknowledged(&core);
    assert_eq!(
        core.read_pinned_snapshot(&theirs).unwrap(),
        PinRead::NotYet("wrong_key")
    );
    let mut publisher = Publisher::new(&core, Some(theirs.clone()));
    for _ in 0..4 {
        assert!(!publisher.tick(MetaRead::Whole).await);
        assert_eq!(publisher.pinned().as_ref(), Some(&theirs), "it is kept");
    }
    assert_eq!(publisher.fetches(), 1);

    read_meta(&writer, &core).await;
    assert!(
        publisher.tick(MetaRead::Whole).await,
        "the key came with the ops"
    );
    assert_covers(publisher.pinned().as_ref(), &[&theirs, &own]);
}
