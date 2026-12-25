//! A snapshot record is the blob its pin names (issue #604).

use super::*;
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

/// [`behind`], re-subscribing every `resync`.
async fn behind_with(writer: &Core, dir: &Path, resync: Duration) -> Core {
    let payload = writer
        .pair_device_in_process("behind".into(), "test".into(), [3; 32], [4; 32])
        .unwrap();
    let mut cfg = make_cfg(dir);
    cfg.sync = Some(SyncConfig::new("ws://unused/sync").with_resync_interval(resync));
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
    /// Never finish an Inbox replay.
    hold_inbox: bool,
    /// Do not report the Inbox's gap: it is still on its way.
    silent_gap: bool,
    /// The chunks of each upload, whose id is its index here.
    uploads: Vec<Vec<u8>>,
    connects: u32,
    fetches: u32,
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
        let relay = self.0.lock();
        let record = relay
            .pinned
            .as_ref()
            .filter(|_| *stream_id == sunrise_domain::INBOX_STREAM_BYTES);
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
        let bytes = &self.0.lock().uploads[upload];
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
    ) -> Result<sunrise_sync::SnapshotPin, TransportError> {
        let mut relay = self.0.lock();
        let named = |b: &&Vec<u8>| crate::snapshot_sync::blob_id_of(b) == *blob_id;
        let bytes = relay.uploads.iter().find(named).unwrap().clone();
        let size_bytes = bytes.len() as u64;
        if *stream_id == sunrise_domain::INBOX_STREAM_BYTES {
            relay.pinned = Some(bytes);
        }
        Ok(sunrise_sync::SnapshotPin {
            blob_id: *blob_id,
            size_bytes,
        })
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
/// a record of its own, ticks before it has read what it missed. It leaves
/// alone the pinned record that covers those ops, and is caught up from it.
/// Replacing it would delete the relay's only copy of them.
#[tokio::test(start_paused = true)]
async fn a_returning_compactor_does_not_replace_a_record_that_covers_more() {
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
    // Several ticks pass before the gap report arrives.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(inbox_len(&core).await, 1, "it has not caught up yet");
    {
        let mut relay = relay.lock();
        assert_eq!(relay.pinned.as_ref(), Some(&record), "the pin stands");
        // The first tick's compaction wrote the one it holds now.
        assert_eq!(relay.fetches, 1, "compared once, and not on every tick");
        relay.hold_inbox = false;
        relay.silent_gap = false;
    }
    wait_state(&core, SyncState::Live).await;
    assert_eq!(inbox_len(&core).await, 2, "nothing was lost");
    assert_ne!(relay.lock().pinned, Some(stale));
    core.shutdown().await;
}

/// #1530: what a pinned record may be replaced with. One that covers it, or
/// anything where it is not a record, but never one that reaches less far, nor
/// any where only a newer build can tell.
#[tokio::test]
async fn a_pin_is_replaced_only_by_a_record_that_covers_it() {
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let writer = open_arc(dw.path()).await;
    let core = behind(&writer, dir.path()).await;
    let theirs = own_inbox_record(&writer).await;
    let older = own_inbox_record(&core).await;
    let own = own_inbox_record(&core).await;
    let (_, newer_build) = newer_records(&core, &older).swap_remove(0);
    let own_id = crate::snapshot_sync::blob_id_of(&own);

    for (what, pinned, replaced) in [
        ("nothing", None, true),
        ("its own older record", Some(older), true),
        ("not a record", Some(b"not a record".to_vec()), true),
        ("another device's ops", Some(theirs), false),
        ("a newer build's", Some(newer_build), false),
    ] {
        // As a process that has published nothing yet sees it.
        core.note_snapshot_published(sunrise_domain::INBOX_STREAM_BYTES, [0; 16]);
        let relay = Arc::new(parking_lot::Mutex::new(EvictingRelay {
            pinned: pinned.clone(),
            ..EvictingRelay::default()
        }));
        let mut withheld = crate::snapshot_sync::Withheld::new();
        for _ in 0..3 {
            crate::snapshot_sync::publish(
                &core,
                &mut EvictingTransport(Arc::clone(&relay)),
                &mut withheld,
            )
            .await;
        }
        let relay = relay.lock();
        let now = relay
            .pinned
            .as_deref()
            .map(crate::snapshot_sync::blob_id_of);
        assert_eq!(now == Some(own_id), replaced, "{what}");
        assert_eq!(relay.pinned == pinned, !replaced, "{what}");
        assert_eq!(relay.fetches, u32::from(pinned.is_some()), "{what}");
    }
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
