//! A writer from a build newer than any in the run.
//!
//! The property needs ops carrying kinds, fields and enum values that only a
//! newer build has. `HEAD` has none of those relative to itself, and one
//! relative to `core-v0.2.0` that a task carries ([`FutureWrite::NeverStale`]),
//! so the harness supplies the rest: it takes a real device of the account (paired by `HEAD`, holding a real cert
//! and the Stream's key), and seals ops that device's build could not have
//! written, the way the next build will write them. Each is built from a `HEAD`
//! `Task` — so it is exactly the shape `HEAD` itself writes — and then given
//! the one thing a newer build would add.
//! The ops never touch the relay. The harness hands each one to every replica
//! with `apply_remote`, in an order the scenario chooses, which is what lets a
//! property put a newer op on either side of a concurrent older-build write.

use std::collections::BTreeMap;

use ciborium::value::Value;
use rand_chacha::rand_core::{Rng, SeedableRng};
use rand_chacha::ChaCha20Rng;
use sunrise_cbor::version::{doc_schema_fp_prefix, DOC_SCHEMA_V, ENVELOPE_FORMAT_V};
use sunrise_cbor::{CborValue, Hlc};
use sunrise_crypto::keys::{DeviceSigningKeyPair, StreamKey};
use sunrise_crypto::op_envelope::{seal_envelope, OpEnvelope};
use sunrise_crypto::suite::{AeadAlgId, SigAlgId};
use sunrise_domain::{SunriseTime, Task, TaskState};

/// The unknown top-level field a newer build sets.
pub const FUTURE_FIELD: &str = "x326_note";
/// The task state a newer build writes.
pub const FUTURE_STATE: &str = "x326_waiting";
/// The `SunriseTime` kind a newer build writes into `due_at`.
pub const FUTURE_TIME_KIND: &str = "x326_lunar";
/// The op kind a newer build writes.
pub const FUTURE_OP_KIND: &str = "X326Annotate";

/// The six shapes of newer-build write the harness generates. Each names the
/// rule in `docs/02-domain/schema-versioning.md` §Compatibility rules it
/// exercises.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FutureWrite {
    /// A top-level field the reader does not model (rule 1, top level).
    Field,
    /// `Task.never_stale` (#1473): a field `HEAD` models and `core-v0.2.0`
    /// does not (rule 1, top level).
    NeverStale,
    /// An enum value the reader does not know (rule 2).
    EnumValue,
    /// A nested value of a kind the reader does not know: a `SunriseTime`
    /// kind inside `due_at` (rule 1 below the top level).
    NestedKind,
    /// An op kind the reader does not know (parking).
    OpKind,
    /// An op of a newer schema whose payload the reader cannot decode, which
    /// is parked as well (ADR-0083 §3).
    Unreadable,
}

impl FutureWrite {
    /// Every shape, for strategies and for documentation tables.
    pub const ALL: [Self; 6] = [
        Self::Field,
        Self::NeverStale,
        Self::EnumValue,
        Self::NestedKind,
        Self::OpKind,
        Self::Unreadable,
    ];
}

/// Seals newer-build ops as one certified device of the account.
#[derive(Debug)]
pub(crate) struct FutureWriter {
    device_id: [u8; 16],
    signing_seed: [u8; 32],
    stream_id: [u8; 16],
    epoch: u32,
    key: [u8; 32],
    next_seq: u64,
    rng: ChaCha20Rng,
    /// How far past the wall clock each op is stamped.
    lead_ms: u64,
}

impl FutureWriter {
    /// `device_id` and `signing_seed` are the paired device's; `epoch` and
    /// `key` its current key for `stream_id`. Each op is stamped `lead_ms`
    /// past the wall clock it is sealed at, [`STAMP_LEAD_MS`] in a normal run.
    ///
    /// The device must never write to `stream_id` itself: this writer owns
    /// that `(stream, device)` sequence from 1. A paired device that issues no
    /// commands still publishes a `StreamDigest` into every stream it has
    /// applied an op in (ADR-0043 §5), so the harness shuts the device's own
    /// core down once the account is synced.
    pub(crate) fn new(
        device_id: [u8; 16],
        signing_seed: [u8; 32],
        stream_id: [u8; 16],
        epoch: u32,
        key: [u8; 32],
        lead_ms: u64,
    ) -> Self {
        Self {
            device_id,
            signing_seed,
            stream_id,
            epoch,
            key,
            next_seq: 1,
            rng: ChaCha20Rng::seed_from_u64(u64::from_le_bytes(
                device_id[..8].try_into().expect("8 bytes"),
            )),
            lead_ms,
        }
    }

    /// Seal `write` applied to `current`, the task as `HEAD` holds it now, at
    /// `now_ms`.
    pub(crate) fn seal(
        &mut self,
        write: FutureWrite,
        current: &Task,
        now_ms: u64,
        n: u32,
    ) -> Vec<u8> {
        let inner = match write {
            FutureWrite::Field => {
                let mut t = current.clone();
                t.unknown.insert(
                    FUTURE_FIELD.to_owned(),
                    CborValue(Value::Text(format!("note {n}"))),
                );
                update(&t)
            }
            FutureWrite::NeverStale => {
                let mut t = current.clone();
                t.never_stale = true;
                update(&t)
            }
            FutureWrite::EnumValue => {
                let mut t = current.clone();
                t.state = TaskState::from_raw(FUTURE_STATE);
                update(&t)
            }
            FutureWrite::NestedKind => {
                let mut t = current.clone();
                let mut raw = BTreeMap::new();
                raw.insert(
                    "phase".to_owned(),
                    CborValue(Value::Text(format!("waxing {n}"))),
                );
                t.hard_due_at = Some(SunriseTime::Unknown {
                    kind: FUTURE_TIME_KIND.to_owned(),
                    raw,
                });
                update(&t)
            }
            FutureWrite::Unreadable => encode(&Value::Map(vec![(
                Value::Text("TaskUpdate".to_owned()),
                Value::Text(format!("a task is not a map {n}")),
            )])),
            FutureWrite::OpKind => {
                let body = Value::Map(vec![
                    (
                        Value::Text("task".to_owned()),
                        Value::Text(current.id.to_str()),
                    ),
                    (
                        Value::Text("note".to_owned()),
                        Value::Text(format!("annotation {n}")),
                    ),
                ]);
                encode(&Value::Map(vec![(
                    Value::Text(FUTURE_OP_KIND.to_owned()),
                    body,
                )]))
            }
        };
        let (doc_schema_v, schema_fp) = match write {
            // This build has no registry entry for the version after its own.
            FutureWrite::Unreadable => (u32::from(DOC_SCHEMA_V) + 1, Some([0x26; 8])),
            _ => (
                u32::from(DOC_SCHEMA_V),
                doc_schema_fp_prefix(u32::from(DOC_SCHEMA_V)),
            ),
        };
        let mut nonce = [0u8; 24];
        self.rng.fill_bytes(&mut nonce);
        let seq = self.next_seq;
        self.next_seq += 1;
        let env = OpEnvelope {
            v: u32::from(ENVELOPE_FORMAT_V),
            stream_id: self.stream_id,
            device_id: self.device_id,
            seq,
            hlc: Hlc {
                physical_ms: self.stamp_ms(now_ms),
                logical: 0,
            },
            aead_alg: AeadAlgId::XChaCha20Poly1305,
            sig_alg: SigAlgId::Ed25519,
            epoch: self.epoch,
            nonce,
            payload: inner,
            sig: [0u8; 64],
            doc_schema_v,
            schema_fp,
            prev_hash: None,
            heads: Vec::new(),
            unknown: BTreeMap::new(),
        };
        seal_envelope(
            env,
            Some(&StreamKey::from_bytes(self.key)),
            &DeviceSigningKeyPair::from_secret_bytes(&self.signing_seed),
        )
        .expect("a well-formed envelope seals")
    }

    /// The HLC physical time an op sealed at wall time `now_ms` carries.
    pub(crate) const fn stamp_ms(&self, now_ms: u64) -> u64 {
        now_ms + self.lead_ms
    }
}

/// How far past the wall clock a newer op is stamped in a normal run.
///
/// One past it: a newer write the scenario issues after a settle must order
/// after everything that settle saw. It must also order before every write
/// the scenario issues after it, or which of the two wins is decided by how
/// many milliseconds the steps between them took, which no seed fixes
/// (#1327). Every shape a reader can decode but `OpKind` is a whole `Task`, so a concurrent
/// rename on the side still owed the op would race the title it carries. The
/// harness waits out the stamp before the next step (`Run::future`), which
/// makes every later write, on either side and with or without the op, order
/// after it.
pub const STAMP_LEAD_MS: u64 = 1;

/// A `task.update` op carrying `t`, in the externally tagged form every
/// build's inner-op codec reads.
fn update(t: &Task) -> Vec<u8> {
    let body = Value::serialized(t).expect("a Task serializes");
    encode(&Value::Map(vec![(
        Value::Text("TaskUpdate".to_owned()),
        body,
    )]))
}

pub(super) fn encode(v: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::ser::into_writer(v, &mut out).expect("CBOR encodes");
    out
}
