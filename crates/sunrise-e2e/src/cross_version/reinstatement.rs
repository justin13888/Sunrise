//! A revocation withdrawn by one build for a device of the other: the keys a
//! `HEAD` device seals to the reinstated one, read by whichever build that one
//! runs (ADR-0056 §4, #1550).

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ciborium::value::Value;
use rand_core::{Rng as _, SeedableRng as _};
use sunrise_cbor::hlc::Hlc;
use sunrise_cbor::{doc_schema_fp_prefix, DOC_SCHEMA_V, ENVELOPE_FORMAT_V};
use sunrise_core::control_op::{KeyEnvelopePayload, Recipient};
use sunrise_core::feature::REVOKE_WITHDRAW_FEATURE;
use sunrise_core::{Clock, Command, Core, RevokeReason, SystemClock, WithdrawalOutcome};
use sunrise_crypto::suite::{AeadAlgId, SigAlgId};
use sunrise_crypto::{
    hpke_seal, key_envelope_info, seal_envelope, stream_key_id, DeviceDhKeyPair,
    DeviceSigningKeyPair, OpEnvelope, StreamKey, VaultRootKey,
};
use sunrise_domain::{INBOX_STREAM_BYTES, META_DOMAIN_BYTES};
use sunrise_id::{EntityKind, EntityRef};
use sunrise_server::ServerConfig;
use sunrise_storage::Db;

use super::events::{take_head_events, LoggedEvent};
use super::future::encode;
use super::replica::{HeadReplica, Replica};
use super::step::Mode;
use super::{open_pair, Pair, POLL};

/// How long any one wait may take.
const TIMEOUT: Duration = Duration::from_secs(60);

/// Where a device revoked for good plants a key of its own with C, in every
/// Stream it can, before C hands its keys back to A.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Planted {
    /// Nowhere: there is no such device.
    No,
    /// At C's live epoch, under an id that sorts below the live key's.
    BesideTheLiveKey,
    /// Above C's live epoch.
    AboveTheLiveKey,
}

/// C, a `HEAD` device, revokes A, a paired device of the build `mode` names,
/// writes a task A cannot read, withdraws, and writes another. A reads both,
/// and B reads what A then writes. B holds no planted key, so it cannot where A
/// wrote under one. Returns the baseline's commit, or `None` in the control
/// run.
///
/// # Panics
/// When A or B does not end reading its tasks, or logs an op as corruption.
pub async fn reinstatement_crossing(mode: &Mode, planted: Planted) -> Option<String> {
    let dir = tempfile::tempdir().expect("tempdir");
    let (addr, relay) = crate::spawn_relay_with(ServerConfig::default(), |s| s).await;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let _ = take_head_events();
    let Pair {
        mut a,
        baseline_ref,
        b,
        device_a,
        root,
    } = open_pair(mode, dir.path(), addr, &clock)
        .await
        .unwrap_or_else(|(_, refusal)| panic!("the account did not open: {refusal:?}"));
    // C and not B: a revocation by the device that created the account rotates
    // the identity, and a withdrawal cannot bring its target back.
    let (core_c, keys_c) = open_paired(&dir.path().join("c"), &b, addr, &clock).await;
    let r = match planted {
        Planted::No => None,
        _ => Some(open_paired(&dir.path().join("r"), &b, addr, &clock).await),
    };
    let device_b = b.device_id();
    let mut b = HeadReplica(b);
    let mut c = HeadReplica(Arc::clone(&core_c));
    let inbox = EntityRef::new(EntityKind::Stream, INBOX_STREAM_BYTES);

    wait("C to know both devices and their features", async || {
        c.knows(&[device_a, device_b]).await
            && core_c
                .devices_lacking_feature(REVOKE_WITHDRAW_FEATURE)
                .is_ok_and(|lacking| lacking.is_empty())
            && a.knows(&[core_c.device_id()]).await
    })
    .await;

    let planter = match r {
        None => None,
        Some((core, keys)) => {
            let id = core.device_id();
            wait("C to know the planter", async || c.knows(&[id]).await).await;
            core.shutdown().await;
            let device_id = EntityRef::new(EntityKind::Device, id);
            let reason = RevokeReason::Stolen;
            let revoke = Command::RevokeDevice { device_id, reason };
            core_c.submit(revoke).await.expect("revoke the planter");
            Some((id, keys))
        }
    };

    let target = EntityRef::new(EntityKind::Device, device_a);
    core_c
        .submit(Command::RevokeDevice {
            device_id: target,
            reason: RevokeReason::Lost,
        })
        .await
        .expect("revoke A");
    let missed = c.create_task("while A was out", None, inbox).await;
    let missed = missed.expect("write while A is out");
    wait("the task to reach B", async || {
        b.task(missed).await.is_some()
    })
    .await;
    assert!(a.task(missed).await.is_none(), "A is cut off");

    let mut revoked = None;
    if let Some((id, keys)) = planter {
        plant(&core_c, &keys_c, id, &keys, planted).await;
        revoked = Some(id);
    }
    let withdrawn = core_c
        .submit(Command::WithdrawRevocation { device_id: target })
        .await
        .expect("withdraw A's revocation");
    assert_eq!(
        withdrawn.withdrawal.map(|w| w.outcome),
        Some(WithdrawalOutcome::Reinstated)
    );
    // A build that does not know the request parks it. B, which does, answers.
    core_c.ask_for_stream_keys(&[(INBOX_STREAM_BYTES, 1), (META_DOMAIN_BYTES, 1)]);
    let since = c.create_task("since A is back", None, inbox).await;
    let since = since.expect("write after the withdrawal");
    wait("A to read what it missed and what came since", async || {
        a.task(missed).await.is_some() && a.task(since).await.is_some()
    })
    .await;

    let back = a.create_task("from A, back", None, inbox).await;
    let back = back.expect("A writes");
    wait("B to read what A wrote since", async || {
        b.task(back).await.is_some()
    })
    .await;

    let mut logged = a.take_events().await;
    logged.extend(take_head_events());
    logged.retain(LoggedEvent::is_corrupt_op);
    assert!(logged.is_empty(), "classed as corrupt: {logged:?}");
    a.close().await;
    Box::new(b).close().await;
    let id_c = core_c.device_id();
    drop(core_c);
    Box::new(c).close().await;
    relay.abort();
    if let Some(id) = revoked {
        assert_names_the_revocation(&dir.path().join("b"), root, id_c, id);
    }
    baseline_ref
}

/// What C's keys say they come after (ADR-0041 §Decision 4): B's vault has C's
/// word that they follow the revocation of `revoked`. C seals a key the same way
/// to everybody, so what A read above said it as well, and a build that does not
/// know the field took it.
fn assert_names_the_revocation(dir: &Path, root: [u8; 32], c: [u8; 16], revoked: [u8; 16]) {
    let root = VaultRootKey::from_bytes(root);
    let db = Db::open(&dir.join("vault.db"), &root).expect("B's vault");
    let named: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM stream_key_revocations WHERE named_by = ?1 AND device_id = ?2",
            [&c[..], &revoked[..]],
            |r| r.get(0),
        )
        .expect("read what B was told");
    assert!(named > 0, "C's keys name the revocation");
}

/// The secrets of a device: what seals an op as it, and what is sealed to it.
struct Secrets {
    signing: [u8; 32],
    dh: [u8; 32],
}

async fn open_paired(
    dir: &Path,
    sponsor: &Core,
    addr: SocketAddr,
    clock: &Arc<dyn Clock>,
) -> (Arc<Core>, Secrets) {
    let payload = crate::pair_with(sponsor);
    let secrets = Secrets {
        signing: payload.d_s_priv,
        dh: payload.d_d_priv,
    };
    let core = crate::open_core_paired(
        dir,
        payload.vault_root,
        addr,
        Arc::clone(clock),
        Some(crate::ws_factory(addr)),
        Some(Box::new(payload)),
    )
    .await;
    (core, secrets)
}

/// Hand C the `key_envelope` ops a modified client on the revoked device
/// `from` seals to it, one for the Inbox's key domain and one for the
/// vault-meta stream, under the genesis key every device was paired with.
async fn plant(c: &Core, to: &Secrets, from: [u8; 16], keys: &Secrets, planted: Planted) {
    let held = c.held_stream_keys();
    let genesis = held[&META_DOMAIN_BYTES][&1];
    let to_pub = DeviceDhKeyPair::from_secret_bytes(to.dh).public_bytes();
    let mut rng = rand::rngs::StdRng::seed_from_u64(1550);
    for (n, stream_id) in (0u64..).zip([INBOX_STREAM_BYTES, META_DOMAIN_BYTES]) {
        let (live, honest) = held[&stream_id].last_key_value().expect("C holds a key");
        let honest = stream_key_id(&StreamKey::from_bytes(*honest));
        let mut bytes = [0u8; 32];
        while {
            rng.fill_bytes(&mut bytes);
            stream_key_id(&StreamKey::from_bytes(bytes)) >= honest
        } {}
        let epoch = match planted {
            Planted::AboveTheLiveKey => live + 3,
            _ => *live,
        };
        let info = key_envelope_info(&stream_id, epoch);
        let inner = KeyEnvelopePayload {
            stream_id,
            epoch,
            recipient: Recipient::Device(c.device_id()),
            key_id: stream_key_id(&StreamKey::from_bytes(bytes)),
            hpke_ciphertext: hpke_seal(&to_pub, &info, &bytes, b"", &mut rng).expect("seal"),
            held_by: Vec::new(),
            after: Vec::new(),
            identity: None,
        };
        // The externally tagged form every build's inner-op codec reads.
        let payload = encode(&Value::Map(vec![(
            Value::Text("KeyEnvelope".to_owned()),
            Value::serialized(&inner).expect("a key envelope serializes"),
        )]));
        let mut nonce = [0u8; 24];
        rng.fill_bytes(&mut nonce);
        let env = OpEnvelope {
            v: u32::from(ENVELOPE_FORMAT_V),
            stream_id: META_DOMAIN_BYTES,
            device_id: from,
            // Past everything the device's own core wrote.
            seq: 1_000 + n,
            hlc: Hlc {
                physical_ms: c.now_ms(),
                logical: 0,
            },
            aead_alg: AeadAlgId::XChaCha20Poly1305,
            sig_alg: SigAlgId::Ed25519,
            epoch: 1,
            nonce,
            payload,
            sig: [0u8; 64],
            doc_schema_v: u32::from(DOC_SCHEMA_V),
            schema_fp: doc_schema_fp_prefix(u32::from(DOC_SCHEMA_V)),
            prev_hash: None,
            heads: Vec::new(),
            unknown: BTreeMap::new(),
        };
        let env = seal_envelope(
            env,
            Some(&StreamKey::from_bytes(genesis)),
            &DeviceSigningKeyPair::from_secret_bytes(&keys.signing),
        )
        .expect("seal the op");
        c.apply_remote(&env).await.expect("C keeps the key");
        let at = &c.held_stream_keys()[&stream_id];
        assert!(
            planted == Planted::BesideTheLiveKey || at[&epoch] == bytes,
            "C holds the planted key"
        );
    }
}

async fn wait(what: &str, mut done: impl AsyncFnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while !done().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(POLL).await;
    }
}
