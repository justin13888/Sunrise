//! The recovery flow's pure halves: the code, the blob, the registration,
//! and the replay's progress.

use super::*;
use rand_chacha::ChaCha20Rng;
use rand_core::SeedableRng;
use sunrise_crypto::seal_recovery_blob;

/// The registration a recovery sends names the vault id in Crockford
/// base-32 and carries the cert, so a sibling can revoke and inspect it.
#[test]
fn a_recovering_device_registers_its_vault_id_and_cert() {
    let id = recovering_identity(RecoveringDevice {
        device_pub_s: [7u8; 32],
        device_cert: vec![1, 2, 3],
        vault_device_id: [0u8; 16],
        nickname: "n".into(),
        platform: "linux".into(),
        app_version: Some("1".into()),
    });
    assert_eq!(id.device_pub_s, [7u8; 32]);
    assert_eq!(id.device_cert.as_deref(), Some("AQID"));
    assert_eq!(
        id.vault_device_id.as_deref(),
        Some("00000000000000000000000000")
    );
    assert!(id.device_pub_d.is_none());
    assert_eq!((id.nickname.as_str(), id.platform.as_str()), ("n", "linux"));
}

/// The rule both clients share: a database or a marker holding anything is a
/// vault, and nothing else is.
#[test]
fn a_recovery_directory_is_refused_only_for_a_database_or_a_written_marker() {
    let dir = tempfile::tempdir().unwrap();
    check_recovery_directory(dir.path()).expect("an empty directory holds no vault");
    check_recovery_directory(&dir.path().join("not-yet"))
        .expect("a directory that does not exist yet holds no vault");

    std::fs::write(dir.path().join(".DS_Store"), b"stray").unwrap();
    std::fs::write(dir.path().join(VAULT_ID_FILE), b"").unwrap();
    check_recovery_directory(dir.path()).expect("a stray file and an empty marker are no vault");

    std::fs::write(dir.path().join(VAULT_ID_FILE), b"anything\n").unwrap();
    let refused = check_recovery_directory(dir.path()).unwrap_err();
    assert_eq!(refused.0, dir.path());
    assert_eq!(
        refused.to_string(),
        format!(
            "{} already holds a vault; a recovery creates one and cannot merge into another",
            dir.path().display()
        )
    );

    let db_only = tempfile::tempdir().unwrap();
    std::fs::write(db_only.path().join(VAULT_DB_FILE), b"").unwrap();
    assert!(
        check_recovery_directory(db_only.path()).is_err(),
        "a database is a vault at any size"
    );
}

fn status(applied: u64, remaining: Option<u64>) -> SyncStatus {
    SyncStatus {
        state: sunrise_sync::SyncState::CatchingUp,
        outbox_pending: 0,
        peer_devices: 0,
        last_sync_ms: None,
        replay_applied: applied,
        replay_remaining: remaining,
        needs_update: Vec::new(),
        other_gaps: false,
        relay_keeps_files: false,
        forked: Vec::new(),
        relay_behind: Vec::new(),
        missing_ops: 0,
        skipped: 0,
    }
}

/// #459: n of N where the relay states what is left, n alone where it
/// does not.
#[test]
fn a_replay_reports_a_total_only_where_the_relay_states_one() {
    assert_eq!(
        replay_progress(&status(3, Some(7))),
        RecoveryProgress::Replaying {
            applied: 3,
            total: Some(10)
        }
    );
    assert_eq!(
        replay_progress(&status(10, Some(0))),
        RecoveryProgress::Replaying {
            applied: 10,
            total: Some(10)
        }
    );
    assert_eq!(
        replay_progress(&status(3, None)),
        RecoveryProgress::Replaying {
            applied: 3,
            total: None
        }
    );
}

/// #1204: a code retired in the range's last second names that day; only a
/// stamp past the range names none.
#[test]
fn a_code_retired_in_the_ranges_last_second_names_its_day() {
    assert_eq!(retired_on(Some(253_402_207_200_500)), " on 9999-12-30");
    assert_eq!(retired_on(Some(u64::MAX)), "");
    assert_eq!(retired_on(None), "");
}

#[test]
fn round_trip() {
    let mut rng = ChaCha20Rng::seed_from_u64(7);
    let seed = [9u8; 32];
    let payload = RecoveryPayload {
        id_s_priv: [1u8; 32],
        id_d_priv: [2u8; 32],
        id_s_pub: [3u8; 32],
        id_d_pub: [4u8; 32],
        identity_id: [5u8; 16],
        created_at_ms: 1,
        account_id_s_pub: None,
        meta_genesis_keys: Vec::new(),
    };
    let blob = seal_recovery_blob(&seed, &payload, &mut rng).unwrap();
    let back = recover_identity(&blob, &seed, &payload.identity_id).unwrap();
    assert_eq!(back, payload);
}

/// The flow a user actually runs: twenty-four words in, identity out.
#[test]
fn a_typed_recovery_code_restores_the_identity() {
    let mut rng = ChaCha20Rng::seed_from_u64(11);
    let seed = [0x2bu8; 32];
    let code = sunrise_crypto::bip39::encode_recovery_code(&seed);
    let payload = RecoveryPayload {
        id_s_priv: [1u8; 32],
        id_d_priv: [2u8; 32],
        id_s_pub: [3u8; 32],
        id_d_pub: [4u8; 32],
        identity_id: [5u8; 16],
        created_at_ms: 1,
        account_id_s_pub: None,
        meta_genesis_keys: Vec::new(),
    };
    let blob = seal_recovery_blob(&seed, &payload, &mut rng).unwrap();

    let back = recover_identity_from_code(&blob, code.reveal(), &payload.identity_id).unwrap();
    assert_eq!(back, payload);
}

/// A mistyped word is refused before Argon2id runs, and is reported as a
/// code failure rather than as a decryption failure — the user's next
/// action is "check what you typed", not "find another code".
#[test]
fn a_mistyped_code_is_refused_as_a_code() {
    let mut rng = ChaCha20Rng::seed_from_u64(12);
    let seed = [0x2cu8; 32];
    let code = sunrise_crypto::bip39::encode_recovery_code(&seed);
    let payload = RecoveryPayload {
        id_s_priv: [1u8; 32],
        id_d_priv: [2u8; 32],
        id_s_pub: [3u8; 32],
        id_d_pub: [4u8; 32],
        identity_id: [6u8; 16],
        created_at_ms: 1,
        account_id_s_pub: None,
        meta_genesis_keys: Vec::new(),
    };
    let blob = seal_recovery_blob(&seed, &payload, &mut rng).unwrap();

    let mut words: Vec<&str> = code.reveal().split(' ').collect();
    words.pop();
    assert!(matches!(
        recover_identity_from_code(&blob, &words.join(" "), &payload.identity_id),
        Err(RecoveryFlowError::Code(_))
    ));

    // And a well-formed code for another account fails the AEAD, which is
    // the other half: the two errors must not collapse.
    let other = sunrise_crypto::bip39::encode_recovery_code(&[0x2du8; 32]);
    assert!(matches!(
        recover_identity_from_code(&blob, other.reveal(), &payload.identity_id),
        Err(RecoveryFlowError::Crypto(_))
    ));
}

/// The replay wait ends on a session the relay refused, naming the state,
/// rather than spending its budget and reporting a timeout.
#[tokio::test]
async fn the_replay_wait_ends_on_a_refused_session() {
    use crate::sync::tests::{hello_ack, relay, terminal_close, vault_at, Stuck};
    let dir = tempfile::tempdir().unwrap();
    let core = vault_at(dir.path(), Arc::new(Stuck)).await;
    core.start_sync(relay(vec![hello_ack(), terminal_close()]))
        .unwrap();
    let detail = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        wait_until_live(&core, 3_600_000, &mut |_| {}),
    )
    .await
    .expect("a refused session ends the wait though the clock never moves")
    .expect_err("not live");
    assert!(detail.starts_with("ended Stopped, "), "{detail}");
    core.shutdown().await;
}

/// A relay's transport that also acks each op batch it is sent. Unacked, a
/// batch runs out of retries within seconds and the driver drops the session,
/// which reports `Disconnected` until the next one opens.
struct Acking {
    script: sunrise_core::BoxTransport,
    acks: std::collections::VecDeque<Vec<u8>>,
}

#[async_trait::async_trait]
impl sunrise_sync::Transport for Acking {
    async fn send_frame(&mut self, frame: Vec<u8>) -> Result<(), sunrise_sync::TransportError> {
        use sunrise_wire_protocol::{
            decode_frame, encode_frame, AckPayload, FrameFlags, MsgKind, OpBatchPayload,
        };
        let (header, payload) = decode_frame(&frame).unwrap();
        if header.msg_kind == MsgKind::OpBatch {
            let batch = OpBatchPayload::decode(&payload).unwrap();
            let ack = AckPayload {
                batch_id: batch.batch_id,
                stream_id: batch.stream_id,
                server_first_seen_ms: 0,
            };
            let ack = encode_frame(MsgKind::Ack, FrameFlags::EMPTY, &ack.encode().unwrap());
            self.acks.push_back(ack.unwrap());
        }
        self.script.send_frame(frame).await
    }
    async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, sunrise_sync::TransportError> {
        match self.acks.pop_front() {
            Some(ack) => Ok(Some(ack)),
            None => self.script.recv_frame().await,
        }
    }
    async fn close(&mut self) -> Result<(), sunrise_sync::TransportError> {
        self.script.close().await
    }
}

/// [`crate::sync::tests::relay`], with every op batch acked.
fn acking_relay(frames: Vec<Vec<u8>>) -> sunrise_core::TransportFactory {
    let scripted = crate::sync::tests::relay(frames);
    Arc::new(move |credential| {
        let dialled = scripted(credential);
        Box::pin(async move {
            let acking = Acking {
                script: dialled.await?,
                acks: std::collections::VecDeque::new(),
            };
            Ok(Box::new(acking) as sunrise_core::BoxTransport)
        }) as sunrise_core::ConnectFuture
    })
}

/// A `Degraded` session does not end the replay wait: a restored device
/// passes through it while a deferred stream waits for the account's key
/// bundle. The wait runs out its budget, and says it was still degraded.
///
/// The clock moves when it is read, so the budget is a number of reads and
/// not a time. It starts only once the session is `Degraded`, and the relay
/// acks so that the session stays that way.
#[tokio::test]
async fn the_replay_wait_rides_out_a_degraded_session_until_its_budget() {
    use crate::sync::tests::{cursor_gap, hello_ack, vault_at, Stepping};
    use std::sync::atomic::AtomicU64;
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(Stepping(AtomicU64::new(0)));
    let core = vault_at(dir.path(), clock.clone()).await;
    core.start_sync(acking_relay(vec![hello_ack(), cursor_gap()]))
        .unwrap();
    let before = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        crate::sync::wait_until_caught_up(&core, u64::MAX, &mut |_| {}),
    )
    .await
    .expect("the session reports the gap")
    .unwrap()
    .expect_err("not live");
    assert_eq!(before.state, SyncState::Degraded);

    let started = core.now_ms();
    let detail = wait_until_live(&core, 120_000, &mut |_| {})
        .await
        .expect_err("not live");
    assert!(
        clock.0.load(std::sync::atomic::Ordering::Relaxed) >= started + 120_000,
        "the wait returned before its budget: {detail}"
    );
    assert!(
        detail.starts_with("still Degraded, ") && detail.ends_with(" pending after 120s"),
        "{detail}"
    );
    core.shutdown().await;
}
