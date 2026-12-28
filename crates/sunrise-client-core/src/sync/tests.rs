use super::*;

fn status(state: SyncState, outbox_pending: u32) -> SyncStatus {
    SyncStatus {
        state,
        outbox_pending,
        peer_devices: 0,
        last_sync_ms: None,
        replay_applied: 0,
        replay_remaining: None,
        needs_update: Vec::new(),
        other_gaps: false,
        relay_keeps_files: false,
        forked: Vec::new(),
        relay_behind: Vec::new(),
        missing_ops: 0,
        skipped: 0,
    }
}

/// Nothing settles before a fresh session exists: `Live` there is the
/// session the app was suspended with.
#[test]
fn only_a_fresh_session_settles_the_wait() {
    for state in [
        SyncState::Live,
        SyncState::Stopped,
        SyncState::Degraded,
        SyncState::Disconnected,
        SyncState::CatchingUp,
    ] {
        assert_eq!(settled(&status(state, 0), false), None, "{state:?}");
    }
}

#[test]
fn live_with_an_empty_outbox_is_caught_up() {
    assert_eq!(settled(&status(SyncState::Live, 0), true), Some(true));
    assert_eq!(
        settled(&status(SyncState::Live, 3), true),
        None,
        "an op still unacked keeps the wait open"
    );
    assert_eq!(settled(&status(SyncState::CatchingUp, 0), true), None);
    assert_eq!(settled(&status(SyncState::Disconnected, 0), true), None);
}

#[test]
fn a_refusal_or_a_gap_ends_the_wait_without_completing() {
    assert_eq!(settled(&status(SyncState::Stopped, 0), true), Some(false));
    assert_eq!(settled(&status(SyncState::Degraded, 0), true), Some(false));
}

/// The cancel is sticky: a wait that starts after it resolves at once,
/// and one already waiting is woken.
#[tokio::test]
async fn a_cancel_ends_a_wait_before_or_after_it_starts() {
    let early = SyncCancel::new();
    early.cancel();
    tokio::time::timeout(Duration::from_secs(5), early.cancelled())
        .await
        .expect("a handle cancelled first resolves at once");

    let late = Arc::new(SyncCancel::new());
    assert!(!late.is_cancelled());
    let waiter = {
        let late = Arc::clone(&late);
        tokio::spawn(async move { late.cancelled().await })
    };
    late.cancel();
    tokio::time::timeout(Duration::from_secs(5), waiter)
        .await
        .expect("a waiting handle is woken")
        .expect("the waiter ran");
    assert!(late.is_cancelled());
}

/// A transport whose stream never yields: what a socket that died while
/// the app was suspended looks like from here.
struct Silent;

#[async_trait::async_trait]
impl Transport for Silent {
    async fn send_frame(&mut self, _frame: Vec<u8>) -> Result<(), TransportError> {
        Ok(())
    }
    async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        std::future::pending().await
    }
    async fn close(&mut self) -> Result<(), TransportError> {
        Ok(())
    }
}

/// The kick is what rescues a session stuck on a dead stream: the wrapped
/// transport reports the stream ended, which the driver answers by
/// dialling again.
#[tokio::test]
async fn a_kick_ends_a_session_dialled_before_it() {
    let link = SyncLink::new();
    let mut stale = link.wrap(Box::new(Silent));
    assert_eq!(link.dialled(), 1);
    link.kick();
    let ended = tokio::time::timeout(Duration::from_secs(5), stale.recv_frame())
        .await
        .expect("a kicked transport answers at once");
    assert!(matches!(ended, Ok(None)), "{ended:?}");
}

/// A transport dialled after the kick is the fresh session the kick asked
/// for, and must not be ended by it.
///
/// Under a paused clock the timeout fires only once every task is idle, so
/// it runs out only if the stream had nothing ready, however loaded the
/// host is. The kick that follows proves the same stream does see a kick.
#[tokio::test(start_paused = true)]
async fn a_kick_spares_a_session_dialled_after_it() {
    let link = SyncLink::new();
    link.kick();
    let mut fresh = link.wrap(Box::new(Silent));
    assert_eq!(link.dialled(), 1);
    let waited = tokio::time::timeout(Duration::from_secs(60), fresh.recv_frame()).await;
    assert!(
        waited.is_err(),
        "the fresh session keeps waiting on its stream"
    );
    link.kick();
    let ended = tokio::time::timeout(Duration::from_secs(60), fresh.recv_frame())
        .await
        .expect("a later kick ends it");
    assert!(matches!(ended, Ok(None)), "{ended:?}");
}

/// A transport that answers every [`Transport`] method with an error naming
/// that method, so a caller can tell which method of `Echo` it reached.
struct Echo;

fn echoed(method: &str) -> TransportError {
    TransportError::Protocol(method.to_string())
}

#[async_trait::async_trait]
impl Transport for Echo {
    async fn send_frame(&mut self, _frame: Vec<u8>) -> Result<(), TransportError> {
        Err(echoed("send_frame"))
    }
    async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        Err(echoed("recv_frame"))
    }
    async fn close(&mut self) -> Result<(), TransportError> {
        Err(echoed("close"))
    }
    async fn revoke_device(
        &mut self,
        _device_id: [u8; 16],
    ) -> Result<RevokeOutcome, TransportError> {
        Err(echoed("revoke_device"))
    }
    async fn reinstate_device(
        &mut self,
        _device_id: [u8; 16],
    ) -> Result<ReinstateOutcome, TransportError> {
        Err(echoed("reinstate_device"))
    }
    async fn device_standings(
        &mut self,
        _devices: &[[u8; 16]],
    ) -> Result<sunrise_sync::DeviceStandings, TransportError> {
        Err(echoed("device_standings"))
    }

    async fn tell_revocation(
        &mut self,
        _told: &sunrise_sync::ToldRevocation,
    ) -> Result<bool, TransportError> {
        Err(echoed("tell_revocation"))
    }

    async fn relay_heads(
        &mut self,
        _streams: &[[u8; 16]],
    ) -> Result<sunrise_sync::RelayHeads, TransportError> {
        Err(echoed("relay_heads"))
    }
    async fn blob_init(
        &mut self,
        _stream_id: &[u8; 16],
        _chunk_count: u32,
        _size_bytes: u64,
    ) -> Result<String, TransportError> {
        Err(echoed("blob_init"))
    }
    async fn blob_put_chunk(
        &mut self,
        _upload_id: &str,
        _chunk_idx: u32,
        _bytes: &[u8],
    ) -> Result<(), TransportError> {
        Err(echoed("blob_put_chunk"))
    }
    async fn blob_finalize(
        &mut self,
        _upload_id: &str,
        _ciphertext_hash: &[u8; 32],
        _chunk_hashes: &[[u8; 32]],
    ) -> Result<BlobCommit, TransportError> {
        Err(echoed("blob_finalize"))
    }
    async fn blob_upload_status(
        &mut self,
        _upload_id: &str,
    ) -> Result<Option<Vec<u32>>, TransportError> {
        Err(echoed("blob_upload_status"))
    }
    async fn blob_fetch_chunk(
        &mut self,
        _blob_id: &[u8; 16],
        _chunk_idx: u32,
        _grant: Option<&[u8; 16]>,
    ) -> Result<sunrise_sync::BlobChunk, TransportError> {
        Err(echoed("blob_fetch_chunk"))
    }
    async fn blob_delete(
        &mut self,
        _blob_id: &[u8; 16],
        _removed: &sunrise_sync::RemovedBlob,
    ) -> Result<sunrise_sync::BlobRemoval, TransportError> {
        Err(echoed("blob_delete"))
    }
    async fn blob_restore(
        &mut self,
        _blob_id: &[u8; 16],
    ) -> Result<sunrise_sync::BlobRestored, TransportError> {
        Err(echoed("blob_restore"))
    }
    async fn blobs_missing(
        &mut self,
        _blobs: &[[u8; 16]],
    ) -> Result<Vec<[u8; 16]>, TransportError> {
        Err(echoed("blobs_missing"))
    }

    async fn blob_restores_told(&mut self, _as_of_ms: Option<u64>) -> Result<u64, TransportError> {
        Err(echoed("blob_restores_told"))
    }
    fn blob_channel(&self, _bearer: Option<&str>) -> Option<sunrise_core::BoxTransport> {
        Some(Box::new(Echo))
    }
    async fn snapshot_latest_granted(
        &mut self,
        _stream_id: &[u8; 16],
        _grant: &[u8; 16],
    ) -> Result<Option<sunrise_sync::SnapshotPin>, TransportError> {
        Err(echoed("snapshot_latest_granted"))
    }
    async fn snapshot_latest(
        &mut self,
        _stream_id: &[u8; 16],
    ) -> Result<Option<sunrise_sync::SnapshotPin>, TransportError> {
        Err(echoed("snapshot_latest"))
    }
    async fn snapshot_pin(
        &mut self,
        _stream_id: &[u8; 16],
        _blob_id: &[u8; 16],
        _replaces: Option<&[u8; 16]>,
    ) -> Result<sunrise_sync::SnapshotPinned, TransportError> {
        Err(echoed("snapshot_pin"))
    }
    async fn key_bundle_latest(
        &mut self,
    ) -> Result<Option<sunrise_sync::KeyBundlePin>, TransportError> {
        Err(echoed("key_bundle_latest"))
    }
    async fn key_bundle_pin(
        &mut self,
        _blob_id: &[u8; 16],
        _manifest_digest: &[u8; 32],
        _replaces: Option<&[u8; 16]>,
    ) -> Result<sunrise_sync::KeyBundlePinned, TransportError> {
        Err(echoed("key_bundle_pin"))
    }
    async fn identity_chain_latest(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        Err(echoed("identity_chain_latest"))
    }
    async fn identity_chain_pin(
        &mut self,
        _chain: &[u8],
        _replaces: Option<&[u8; 32]>,
    ) -> Result<sunrise_sync::IdentityChainPinned, TransportError> {
        Err(echoed("identity_chain_pin"))
    }
    async fn recovery_blob_replace(&mut self, _blob: &[u8]) -> Result<(), TransportError> {
        Err(echoed("recovery_blob_replace"))
    }
}

/// The names of the methods `pub trait Transport` declares, read from its
/// source, so a method added to the trait shows up here without anyone
/// remembering to list it.
fn transport_trait_methods() -> Vec<String> {
    let source = include_str!("../../../sunrise-sync/src/transport.rs");
    let body = source
        .split_once("pub trait Transport: Send + Sync {\n")
        .expect("the trait is declared in transport.rs")
        .1;
    let body = body
        .split_once("\n}\n")
        .expect("the trait body is closed at column 0")
        .0;
    body.lines()
        .filter_map(|line| {
            line.strip_prefix("    async fn ")
                .or_else(|| line.strip_prefix("    fn "))
        })
        .map(|rest| {
            rest.split(['(', '<'])
                .next()
                .expect("a method has a name")
                .to_string()
        })
        .collect()
}

/// Every [`Transport`] method reaches the wrapped transport through a
/// [`SyncLink`]. A method the wrapper leaves to the trait default answers
/// `Unsupported` instead, which is how the snapshot and key-bundle routes
/// were lost on every client before (#1344).
///
/// The list of calls is checked against the trait's own source, so a
/// method added to the trait fails this test until the wrapper, [`Echo`]
/// and the list below all carry it.
#[tokio::test]
async fn a_wrapped_transport_forwards_every_trait_method() {
    let link = SyncLink::new();
    let mut t = link.wrap(Box::new(Echo));
    let id = [7u8; 16];
    let digest = [9u8; 32];
    let told = sunrise_sync::ToldRevocation {
        device_id: id,
        device_key: None,
        revoked_by: digest,
        revoked_at_ms: 0,
        stream_id: id,
        maker: id,
        seen_seq: 0,
    };
    let removed = sunrise_sync::RemovedBlob {
        removed_by: sunrise_sync::RemovingOp {
            stream_id: id,
            device_id: id,
            seq: 1,
        },
        removed_for_ms: 0,
        period_over: false,
    };
    let answers: Vec<(&str, Result<(), TransportError>)> = vec![
        ("send_frame", t.send_frame(vec![1]).await),
        ("recv_frame", t.recv_frame().await.map(drop)),
        ("close", t.close().await),
        ("revoke_device", t.revoke_device(id).await.map(drop)),
        ("reinstate_device", t.reinstate_device(id).await.map(drop)),
        ("relay_heads", t.relay_heads(&[id]).await.map(drop)),
        ("blob_init", t.blob_init(&id, 1, 1).await.map(drop)),
        ("blob_put_chunk", t.blob_put_chunk("u", 0, &[1]).await),
        (
            "blob_finalize",
            t.blob_finalize("u", &digest, &[digest]).await.map(drop),
        ),
        (
            "blob_upload_status",
            t.blob_upload_status("u").await.map(drop),
        ),
        (
            "blob_fetch_chunk",
            t.blob_fetch_chunk(&id, 0, Some(&id)).await.map(drop),
        ),
        ("blob_delete", t.blob_delete(&id, &removed).await.map(drop)),
        ("blob_restore", t.blob_restore(&id).await.map(drop)),
        (
            "device_standings",
            t.device_standings(&[id]).await.map(drop),
        ),
        ("tell_revocation", t.tell_revocation(&told).await.map(drop)),
        ("blobs_missing", t.blobs_missing(&[id]).await.map(drop)),
        (
            "blob_restores_told",
            t.blob_restores_told(None).await.map(drop),
        ),
        (
            "blob_channel",
            // It has no error to answer with: `Echo` is the one that has a
            // channel to give.
            t.blob_channel(None)
                .map_or(Ok(()), |_| Err(echoed("blob_channel"))),
        ),
        (
            "snapshot_latest_granted",
            t.snapshot_latest_granted(&id, &id).await.map(drop),
        ),
        ("snapshot_latest", t.snapshot_latest(&id).await.map(drop)),
        (
            "snapshot_pin",
            t.snapshot_pin(&id, &id, None).await.map(drop),
        ),
        ("key_bundle_latest", t.key_bundle_latest().await.map(drop)),
        (
            "key_bundle_pin",
            t.key_bundle_pin(&id, &digest, Some(&id)).await.map(drop),
        ),
        (
            "identity_chain_latest",
            t.identity_chain_latest().await.map(drop),
        ),
        (
            "identity_chain_pin",
            t.identity_chain_pin(&[1], Some(&digest)).await.map(drop),
        ),
        ("recovery_blob_replace", t.recovery_blob_replace(&[1]).await),
    ];
    for (method, answer) in &answers {
        assert!(
            matches!(answer, Err(TransportError::Protocol(m)) if m == method),
            "{method} did not reach the wrapped transport: {answer:?}"
        );
    }
    let mut called: Vec<String> = answers.iter().map(|(m, _)| (*m).to_string()).collect();
    let mut declared = transport_trait_methods();
    called.sort();
    declared.sort();
    assert_eq!(
        called, declared,
        "every Transport method must be forwarded and exercised here"
    );
}

/// A vault with no driver running is never `Live`, so the wait runs out
/// its budget against the core's clock and hands back the last status.
#[tokio::test]
async fn a_wait_with_no_driver_runs_out_and_reports_the_last_status() {
    #[derive(Debug)]
    struct Frozen;
    impl sunrise_core::Clock for Frozen {
        fn now_ms(&self) -> u64 {
            1_767_225_600_000
        }
        fn timezone(&self) -> String {
            "UTC".to_owned()
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(
        sunrise_core::CoreConfig::with_clock(
            dir.path().to_path_buf(),
            "test",
            Arc::new(Frozen),
            Arc::new(sunrise_core::SystemRng),
        ),
        sunrise_core::Unlock::DevicePaired {
            root: sunrise_crypto::keys::VaultRootKey::from_bytes([4; 32]),
            paired: None,
        },
    )
    .await
    .unwrap();
    let mut seen = 0;
    let last = wait_until_caught_up(&core, 0, &mut |_| seen += 1)
        .await
        .unwrap()
        .expect_err("nothing is syncing");
    assert_eq!(seen, 1, "a zero budget reads once and stops");
    assert_ne!(last.state, SyncState::Live);
    core.shutdown().await;
}

/// What the two tests below wait against: a clock that never moves, so
/// the budget can never run out, and only the state the wait reads can
/// end it.
#[derive(Debug)]
pub(crate) struct Stuck;
impl sunrise_core::Clock for Stuck {
    fn now_ms(&self) -> u64 {
        1_767_225_600_000
    }
    fn timezone(&self) -> String {
        "UTC".to_owned()
    }
}

/// A clock that moves one second each time it is read.
#[derive(Debug)]
pub(crate) struct Stepping(pub(crate) AtomicU64);
impl sunrise_core::Clock for Stepping {
    fn now_ms(&self) -> u64 {
        self.0.fetch_add(1_000, Ordering::Relaxed)
    }
    fn timezone(&self) -> String {
        "UTC".to_owned()
    }
}

pub(crate) async fn vault_at(
    dir: &std::path::Path,
    clock: Arc<dyn sunrise_core::Clock>,
) -> Arc<Core> {
    let core = Core::open(
        sunrise_core::CoreConfig::with_clock(
            dir.to_path_buf(),
            "test",
            clock,
            Arc::new(sunrise_core::SystemRng),
        ),
        sunrise_core::Unlock::DevicePaired {
            root: sunrise_crypto::keys::VaultRootKey::from_bytes([4; 32]),
            paired: None,
        },
    )
    .await
    .unwrap();
    core.sync_credential().set(Some("token".into()));
    Arc::new(core)
}

/// A relay that answers with `frames` and then holds the stream open, so
/// the session ends only when one of them ends it.
struct Scripted(std::collections::VecDeque<Vec<u8>>);

#[async_trait::async_trait]
impl Transport for Scripted {
    async fn send_frame(&mut self, _frame: Vec<u8>) -> Result<(), TransportError> {
        Ok(())
    }
    async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        match self.0.pop_front() {
            Some(frame) => Ok(Some(frame)),
            None => std::future::pending().await,
        }
    }
    async fn close(&mut self) -> Result<(), TransportError> {
        Ok(())
    }
}

pub(crate) fn relay(frames: Vec<Vec<u8>>) -> TransportFactory {
    Arc::new(move |_: CredentialRead| {
        let script = Scripted(frames.clone().into());
        Box::pin(async move { Ok(Box::new(script) as BoxTransport) }) as ConnectFuture
    })
}

pub(crate) fn hello_ack() -> Vec<u8> {
    use sunrise_wire_protocol::{encode_frame, FrameFlags, HelloAck, MsgKind};
    let ack = HelloAck {
        server_app_v: "scripted".into(),
        wire_proto: 1,
        crypto_suite: 1,
        doc_schema_floor: 1,
        capabilities: 0,
        server_time_ms: sunrise_core::Clock::now_ms(&Stuck),
    };
    let body = sunrise_cbor::encode_canonical(&ack).unwrap();
    encode_frame(MsgKind::HelloAck, FrameFlags::EMPTY, &body).unwrap()
}

/// A close the catalogue does not mark retryable, which parks the driver
/// in `Stopped` until the credential is replaced.
pub(crate) fn terminal_close() -> Vec<u8> {
    use sunrise_wire_protocol::{encode_frame, ClosePayload, FrameFlags, MsgKind};
    let body = ClosePayload {
        code: sunrise_error::ErrorCode::AuthDeviceRevoked,
        reason: "scripted".into(),
    }
    .encode()
    .unwrap();
    encode_frame(MsgKind::Close, FrameFlags::EMPTY, &body).unwrap()
}

/// A cursor gap naming no stream, which latches `Degraded` for the session.
pub(crate) fn cursor_gap() -> Vec<u8> {
    use sunrise_wire_protocol::{encode_frame, ErrorPayload, FrameFlags, MsgKind};
    let body = ErrorPayload {
        code: sunrise_error::ErrorCode::SyncCursorGap,
        reason: "scripted".into(),
        stream_id: None,
    }
    .encode()
    .unwrap();
    encode_frame(MsgKind::Error, FrameFlags::EMPTY, &body).unwrap()
}

/// `Stopped` and `Degraded` end the wait at once and hand back the status
/// that ended it, though the clock says the hour-long budget has not
/// begun to run.
#[tokio::test]
async fn a_refused_or_degraded_session_ends_the_wait_with_its_state() {
    for (frames, want) in [
        (vec![hello_ack(), terminal_close()], SyncState::Stopped),
        (vec![hello_ack(), cursor_gap()], SyncState::Degraded),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let core = vault_at(dir.path(), Arc::new(Stuck)).await;
        core.start_sync(relay(frames)).unwrap();
        let waited = tokio::time::timeout(
            Duration::from_secs(30),
            wait_until_caught_up(&core, 3_600_000, &mut |_| {}),
        )
        .await
        .unwrap_or_else(|_| panic!("a {want:?} session left the wait running"));
        let last = waited.unwrap().expect_err("not live");
        assert_eq!(last.state, want);
        assert!(ends_the_wait(last.state));
        core.shutdown().await;
    }
}

/// The other arm: a session that may still go live is waited for until
/// the budget passes on the core's clock, and the status read last says
/// it was neither of the states that end the wait early.
#[tokio::test]
async fn a_session_that_may_still_go_live_waits_out_the_budget() {
    let dir = tempfile::tempdir().unwrap();
    let core = vault_at(dir.path(), Arc::new(Stepping(AtomicU64::new(0)))).await;
    let mut reads = 0;
    let last = wait_until_caught_up(&core, 3_000, &mut |_| reads += 1)
        .await
        .unwrap()
        .expect_err("nothing is syncing");
    assert!(reads > 1, "it waited rather than reading once: {reads}");
    assert!(!ends_the_wait(last.state), "{:?}", last.state);
    core.shutdown().await;
}
