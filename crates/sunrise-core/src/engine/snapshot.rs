//! The signed snapshot record, magic kind 4 (issue #330, ADR-0059,
//! `docs/04-storage/compaction.md` §Snapshot record).
//!
//! A snapshot is one stream's state at a stated causal frontier, sealed under
//! the stream's key and signed by the device that wrote it. A replica that
//! applies one holds what replaying every op through that frontier would have
//! given it, and catches up on the tail from the relay as usual.
//!
//! # Wire shape
//!
//! ```text
//! record = "SR" 0x04 version(u16 BE = 1) || canonical CBOR map
//! ```
//!
//! | Key | Field | |
//! |---|---|---|
//! | 1 | `stream_id` | `bstr .size 16` |
//! | 2 | `epoch` | the stream-key epoch the body is sealed under |
//! | 3 | `generated_by` | the writer's device id |
//! | 4 | `generated_at_ms` | the writer's wall clock |
//! | 5 | `frontier` | `[* [device, seq, root, op_hash, hlc_ms, hlc_logical]]`, sorted by device |
//! | 6 | `digest` | ADR-0043's stream digest of `(device, seq, root)` |
//! | 7 | `cert` | the writer's identity-signed `DeviceCert` |
//! | 8 | `nonce` | 24 random bytes |
//! | 9 | `body` | XChaCha20-Poly1305 of the canonical CBOR body |
//! | 10 | `sig` | Ed25519 by the writer's device key |
//!
//! The body is `{1: doc_state, 2: [* retained envelope]}`: the merge state of
//! [`super::merge::dump_stream_state`], and every op of the stream at or below
//! the frontier whose effect is not in that state, verbatim (control ops,
//! focus and review records, parked ops of kinds this build does not know,
//! and the members of a group still waiting for the rest of it, ADR-0065
//! §6).
//! The AEAD key is the stream key at `epoch` run through the BLAKE3 KDF under
//! [`KEY_CONTEXT`]; the AAD is [`AAD_CONTEXT`], the five magic bytes and the
//! canonical encoding of fields 1 to 8. The signature covers [`SIG_CONTEXT`],
//! the magic bytes and the canonical encoding of fields 1 to 9.
//!
//! # What a reader checks, in order
//!
//! 1. The magic prefix and the format version.
//! 2. The signature, under the writer's cert as this vault holds it, or under
//!    the carried cert once it verifies under an identity on this account's
//!    chain. A writer this replica holds as revoked is refused. What brings
//!    the certs, identities and revocations this is judged by is the
//!    vault-meta stream, so a record of that stream whose writer is refused
//!    has the ops it carries read first, and its writer is judged again.
//! 3. The digest is the digest of the frontier, and the frontier is sorted.
//! 4. The body opens under a key this replica holds at `epoch`.
//! 5. Every frontier entry this replica's own prefix reaches agrees with its
//!    own chain root there. A snapshot that disagrees is of a different
//!    history, and is refused. A device that has to replace or catch up from
//!    such a record joins its state all the same ([`Engine::join_fork`]).
//! 6. An entry counts no further than the relay had ops of its device
//!    ([`RelayReach`]).
//!
//! The snapshot's state is attested by its writer's signature and by nothing
//! finer: the ops it folded are gone, so no single write in it can be
//! re-verified. That is the trust compaction trades for bounded storage, and
//! the reason only a current member's snapshot is accepted.

mod pin;
mod reach;

pub(super) use self::pin::cursor;
use self::pin::{disagreeing, holds_above_prefix};
pub(crate) use self::pin::{ForkJoined, PinClaim, PinMemory};
pub(crate) use self::reach::RelayReach;
pub(super) use self::reach::MAX_PLACE;

use std::collections::BTreeSet;

use ciborium::value::Value;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use sunrise_cbor::hlc::{Hlc, MAX_DRIFT_MS};
use sunrise_cbor::magic::{decode_prefix, write_prefix, MagicKind, MAGIC_LEN};
use sunrise_crypto::blake3_kdf::derive_key_32;
use sunrise_crypto::keys::verify_ed25519;
use sunrise_crypto::{
    aead_open_xchacha, aead_seal_xchacha, decode_envelope, device_id_from_pub, stream_digest,
    DeviceCert, FrontierEntry, OpEnvelope, StreamKey, AEAD_NONCE_LEN,
};
use sunrise_storage::{Db, DbError};

use super::chain::{claim_missing, frontier, held_op_hash, settle_below_floor};
use super::compaction::{compactable_kinds, floor_of, floor_seq, raise_floor, Floor, Reach};
use super::groups::event_of;
use super::merge::{dump_stream_state, join_stream_state, refuse_newer_doc_state, to_sql};
use super::oplog::upsert_sync_cursor;
use super::passed::{
    lacking, note_lacking, note_other, note_passed_by, own_root, settle_by_writer, Body,
};
use super::{Engine, EngineError, LogKeys, ShareKeys, META_STREAM};
use crate::bytes::hex_short;
use crate::events::DomainEvent;

/// The snapshot record's format version, carried in its magic prefix.
pub const SNAPSHOT_FORMAT_V: u16 = 1;

/// KDF context that turns a stream key into a snapshot body key.
const KEY_CONTEXT: &str = "sunrise.snapshot.key.v1";
/// Domain separator for the body's AAD.
const AAD_CONTEXT: &[u8] = b"sunrise.snapshot.aad.v1";
/// Domain separator for the writer's signature.
const SIG_CONTEXT: &[u8] = b"sunrise.snapshot.sig.v1";

/// A stream and its snapshot record, verbatim.
pub type StreamRecord = ([u8; 16], Vec<u8>);

/// What [`Engine::apply_snapshot`] did with a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotApplied {
    /// The state was joined in and the stream's floors rose to the frontier.
    Applied {
        /// Entities re-projected from the joined state.
        entities: usize,
        /// Retained ops the record carried.
        retained: usize,
    },
    /// This replica's own prefix already reaches every frontier entry, so the
    /// record holds nothing it lacks. Nothing was written. Or it does so but for
    /// entries that are not believed (`RelayReach`): then the record's state
    /// was joined, and no floor rose.
    Covered,
    /// No key this replica holds at the record's epoch. Nothing was written;
    /// apply it again once the key has arrived.
    NoKey,
    /// Some retained ops could not be applied yet, because the key they are
    /// sealed under has not arrived. They wait in the deferred queue and
    /// the floors were not raised; apply the record again once they are in.
    Pending {
        /// Retained ops still missing from the op log.
        missing: usize,
    },
}

/// Which check [`Engine::apply_snapshot`] refused a record at. Each says
/// whether this replica's refusal of the same bytes can ever become untrue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotRefusal {
    /// It is not a record of a format this build has, or its content is not
    /// shaped as one. Never untrue: the bytes alone decide it. A newer format
    /// is [`EngineError::NewerBuild`] instead.
    Malformed,
    /// Its signature is not the writer's, or its digest is not its frontier's.
    /// Never untrue: a device's id is the hash of its signing key, so no later
    /// cert gives the writer another, and the digest is of the bytes alone.
    Forged,
    /// This replica holds the writer as revoked. It can become untrue: a
    /// revocation is withdrawn by its author (ADR-0056), and unwound once its
    /// author is found revoked (ADR-0041).
    RevokedWriter,
    /// Its frontier disagrees with this replica's own chain. Never untrue: the
    /// first op held at a position stays the one held, and a floor keeps its
    /// root.
    OtherHistory,
    /// The writer's cert verifies under no identity on this account's chain,
    /// or the receive path refused an op it carries. It can become untrue: the
    /// vault-meta stream brings what both are checked against.
    Unverified,
    /// The keys held at its epoch do not open its body, or an op it carries is
    /// opened by none held at that op's. It can become untrue: two devices can
    /// have minted one epoch, so the key that does may still arrive.
    WrongKey,
    /// It names a time further ahead of this device's clock than any clock may
    /// be. It becomes untrue as time passes.
    ClockAhead,
}

/// What can make a [`SnapshotRefusal`] untrue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RevisedBy {
    /// Nothing: this replica refuses the record whatever it comes to hold.
    Nothing,
    /// An op of the vault-meta stream.
    VaultMeta,
    /// A key.
    Key,
    /// The clock.
    Time,
}

impl SnapshotRefusal {
    /// What can make this refusal untrue.
    pub(crate) const fn revised_by(self) -> RevisedBy {
        match self {
            Self::Malformed | Self::Forged | Self::OtherHistory => RevisedBy::Nothing,
            Self::RevokedWriter | Self::Unverified => RevisedBy::VaultMeta,
            Self::WrongKey => RevisedBy::Key,
            Self::ClockAhead => RevisedBy::Time,
        }
    }

    /// The refusal in a log field.
    pub(crate) const fn reason(self) -> &'static str {
        match self {
            Self::Malformed => "malformed",
            Self::Forged => "forged",
            Self::RevokedWriter => "revoked_writer",
            Self::OtherHistory => "other_history",
            Self::Unverified => "unverified",
            Self::WrongKey => "wrong_key",
            Self::ClockAhead => "clock_ahead",
        }
    }
}

fn refused(kind: SnapshotRefusal, why: impl Into<String>) -> EngineError {
    EngineError::SnapshotRefused {
        kind,
        why: why.into(),
    }
}

fn malformed(why: &str) -> EngineError {
    refused(SnapshotRefusal::Malformed, why)
}

fn int(n: u64) -> Value {
    Value::Integer(n.into())
}

fn key(n: u64) -> Value {
    int(n)
}

fn as_u64(v: &Value) -> Option<u64> {
    u64::try_from(v.as_integer()?).ok()
}

fn fixed<const N: usize>(v: &Value) -> Option<[u8; N]> {
    v.as_bytes()?.as_slice().try_into().ok()
}

fn encode(v: &Value) -> Result<Vec<u8>, EngineError> {
    sunrise_cbor::encode_canonical(v).map_err(|e| EngineError::Cbor(e.to_string()))
}

fn prefix() -> [u8; MAGIC_LEN] {
    let mut p = [0u8; MAGIC_LEN];
    write_prefix(&mut p, MagicKind::Snapshot, SNAPSHOT_FORMAT_V);
    p
}

/// `context || magic || canonical(fields)`: what the AAD and the signature
/// are computed over.
fn bound(context: &[u8], fields: &[(Value, Value)]) -> Result<Vec<u8>, EngineError> {
    let mut out = Vec::with_capacity(context.len() + MAGIC_LEN + 256);
    out.extend_from_slice(context);
    out.extend_from_slice(&prefix());
    out.extend_from_slice(&encode(&Value::Map(fields.to_vec()))?);
    Ok(out)
}

fn body_key(stream_key: &StreamKey) -> [u8; 32] {
    derive_key_32(KEY_CONTEXT, stream_key.as_bytes())
}

/// One frontier entry: the device's prefix end, its chain root, the op hash
/// at that seq and that op's stamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) device: [u8; 16],
    pub(super) floor: Floor,
}

impl Entry {
    fn to_value(self) -> Value {
        Value::Array(vec![
            Value::Bytes(self.device.to_vec()),
            int(self.floor.seq),
            Value::Bytes(self.floor.root.to_vec()),
            Value::Bytes(self.floor.op_hash.to_vec()),
            int(self.floor.hlc.physical_ms),
            int(u64::from(self.floor.hlc.logical)),
        ])
    }

    fn from_value(v: &Value) -> Option<Self> {
        let [device, seq, root, op_hash, ms, logical] = v.as_array()?.as_slice() else {
            return None;
        };
        Some(Self {
            device: fixed(device)?,
            floor: Floor {
                seq: as_u64(seq)?,
                op_hash: fixed(op_hash)?,
                root: fixed(root)?,
                hlc: Hlc {
                    physical_ms: as_u64(ms)?,
                    logical: u32::try_from(as_u64(logical)?).ok()?,
                },
            },
        })
    }

    fn frontier_entry(self) -> FrontierEntry {
        FrontierEntry {
            device_id: self.device,
            seq: self.floor.seq,
            root: self.floor.root,
        }
    }
}

/// A record whose outer fields have been read and nothing checked yet.
struct Record {
    fields: Vec<(Value, Value)>,
    stream_id: [u8; 16],
    epoch: u32,
    generated_by: [u8; 16],
    generated_at_ms: u64,
    entries: Vec<Entry>,
    digest: [u8; 32],
    cert: Vec<u8>,
    nonce: [u8; AEAD_NONCE_LEN],
    body: Vec<u8>,
    sig: [u8; 64],
}

fn parse(record: &[u8]) -> Result<Record, EngineError> {
    let magic = decode_prefix(record).map_err(|_| malformed("bad magic"))?;
    if magic.kind != MagicKind::Snapshot {
        return Err(malformed("not a snapshot record"));
    }
    // Said before the signature is checked, because a newer format may sign
    // differently. A relay that forges the version buys only the message that
    // an update is needed (ADR-0083 §4).
    if magic.version > SNAPSHOT_FORMAT_V {
        return Err(EngineError::NewerBuild("record format"));
    }
    if magic.version != SNAPSHOT_FORMAT_V {
        return Err(malformed("unknown format version"));
    }
    // Read before the signature is checked, so under the framing bound: the
    // record is three levels deep (its map, the frontier, one entry), and a
    // newer format is a new version, refused above.
    let map: Value =
        sunrise_cbor::decode_canonical_within(&record[MAGIC_LEN..], sunrise_cbor::MAX_VALUE_DEPTH)
            .map_err(|_| malformed("not canonical CBOR"))?;
    let Value::Map(fields) = map else {
        return Err(malformed("not a map"));
    };
    let field = |n: u64| {
        fields
            .iter()
            .find(|(k, _)| as_u64(k) == Some(n))
            .map(|(_, v)| v)
            .ok_or_else(|| malformed("missing field"))
    };
    let entries = field(5)?
        .as_array()
        .ok_or_else(|| malformed("frontier"))?
        .iter()
        .map(Entry::from_value)
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| malformed("frontier entry"))?;
    if entries.iter().any(|e| e.floor.seq > MAX_PLACE) {
        return Err(malformed("a place no op fits above"));
    }
    Ok(Record {
        stream_id: fixed(field(1)?).ok_or_else(|| malformed("stream_id"))?,
        epoch: as_u64(field(2)?)
            .and_then(|e| u32::try_from(e).ok())
            .ok_or_else(|| malformed("epoch"))?,
        generated_by: fixed(field(3)?).ok_or_else(|| malformed("generated_by"))?,
        generated_at_ms: as_u64(field(4)?).ok_or_else(|| malformed("generated_at_ms"))?,
        entries,
        digest: fixed(field(6)?).ok_or_else(|| malformed("digest"))?,
        cert: field(7)?
            .as_bytes()
            .cloned()
            .ok_or_else(|| malformed("cert"))?,
        nonce: fixed(field(8)?).ok_or_else(|| malformed("nonce"))?,
        body: field(9)?
            .as_bytes()
            .cloned()
            .ok_or_else(|| malformed("body"))?,
        sig: fixed(field(10)?).ok_or_else(|| malformed("sig"))?,
        fields,
    })
}

impl Record {
    /// The entries, but for those of the devices in `beyond`.
    fn believed(&self, beyond: &BTreeSet<[u8; 16]>) -> Vec<Entry> {
        let known = |e: &&Entry| !beyond.contains(&e.device);
        self.entries.iter().filter(known).copied().collect()
    }

    /// Fields `1..=n`, in key order, for the AAD (`n = 8`) and the signature
    /// (`n = 9`).
    fn through(&self, n: u64) -> Vec<(Value, Value)> {
        let mut out: Vec<(Value, Value)> = self
            .fields
            .iter()
            .filter(|(k, _)| as_u64(k).is_some_and(|k| (1..=n).contains(&k)))
            .cloned()
            .collect();
        out.sort_by_key(|(k, _)| as_u64(k));
        out
    }

    /// Steps 2 and 3 of the module docs: the signature verifies under
    /// `d_s_pub`, and the digest is the digest of the frontier, sorted.
    fn verify(&self, d_s_pub: &[u8; 32]) -> Result<(), EngineError> {
        if !verify_ed25519(d_s_pub, &bound(SIG_CONTEXT, &self.through(9))?, &self.sig) {
            return Err(refused(SnapshotRefusal::Forged, "bad signature"));
        }
        let frontier: Vec<FrontierEntry> =
            self.entries.iter().map(|e| e.frontier_entry()).collect();
        let sorted = frontier.windows(2).all(|w| w[0].device_id < w[1].device_id);
        if !sorted || stream_digest(&self.stream_id, &frontier) != self.digest {
            return Err(refused(
                SnapshotRefusal::Forged,
                "the digest is not the digest of the frontier",
            ));
        }
        Ok(())
    }

    /// Step 4: the body, opened under the first of `keys` that opens it, as
    /// its `doc_state` and its retained envelopes.
    fn open_body(&self, keys: &[StreamKey]) -> Result<(Value, Vec<Vec<u8>>), EngineError> {
        let aad = bound(AAD_CONTEXT, &self.through(8))?;
        let body = keys
            .iter()
            .find_map(|k| aead_open_xchacha(&body_key(k), &self.nonce, &self.body, &aad).ok())
            .ok_or_else(|| {
                refused(
                    SnapshotRefusal::WrongKey,
                    "no key at this epoch opens the body",
                )
            })?;
        let body: Value = sunrise_cbor::decode_canonical(&body)
            .map_err(|_| malformed("body is not canonical"))?;
        let body = body.as_map().ok_or_else(|| malformed("body"))?;
        let part = |n: u64| {
            body.iter()
                .find(|(k, _)| as_u64(k) == Some(n))
                .map(|(_, v)| v)
                .ok_or_else(|| malformed("body field"))
        };
        let doc_state = part(1)?.clone();
        let retained: Vec<Vec<u8>> = part(2)?
            .as_array()
            .ok_or_else(|| malformed("retained"))?
            .iter()
            .map(|v| v.as_bytes().cloned())
            .collect::<Option<_>>()
            .ok_or_else(|| malformed("retained op"))?;
        Ok((doc_state, retained))
    }
}

impl Engine {
    /// Write a snapshot of `stream_id` at this replica's frontier, store it as
    /// the stream's latest, and return the record. `None` when there is
    /// nothing to write or no frontier to state: no key to seal under, no op
    /// held in the stream, or an op held above its device's contiguous
    /// prefix, whose state is in the merge but whose position no frontier can
    /// name.
    ///
    /// [`Self::compact_op_log`] calls this for the streams this replica is the
    /// compactor of. It is public so a transport, or a test, can ask for one.
    ///
    /// # Errors
    /// Storage failures.
    pub fn write_stream_snapshot(
        &self,
        db: &mut Db,
        stream_id: &[u8; 16],
    ) -> Result<Option<Vec<u8>>, EngineError> {
        let now_ms = self.clock.now_ms();
        let me = self.keychain.device_id();
        let record = in_tx(db, |tx| self.snapshot_record(tx, stream_id, now_ms))?;
        if record.is_some() {
            tracing::info!(
                ev = "core.snapshot.written",
                stream_h = hex_short(stream_id),
                sender_h = hex_short(&me),
                "a snapshot of the stream was written at this replica's frontier"
            );
        }
        Ok(record)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "its steps run in order over shared locals; splitting it is a refactor of its own"
    )]
    fn snapshot_record(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        now_ms: u64,
    ) -> Result<Option<Vec<u8>>, EngineError> {
        let Some((epoch, stream_key)) = self.keychain.current_stream_key_tx(tx, stream_id)? else {
            return Ok(None);
        };
        if holds_above_prefix(tx, stream_id)? {
            tracing::debug!(
                ev = "core.snapshot.skipped",
                reason = "gap",
                stream_h = hex_short(stream_id),
                "an op is held above its device's prefix; no frontier states this replica"
            );
            return Ok(None);
        }
        let Some(entries) = held_entries(tx, stream_id, now_ms)? else {
            return Ok(None);
        };

        let kinds = compactable_kinds();
        let in_list = kinds
            .iter()
            .map(|k| format!("'{k}'"))
            .collect::<Vec<_>>()
            .join(", ");
        let doc_state = dump_stream_state(tx, stream_id)?;
        // A replacement of the account identity that this device does not follow comes last.
        // A device that reads the record follows the first one it reads, and any device
        // that held the old identity can date its own back (ADR-0089).
        let followed = self
            .chain_identities(tx)?
            .iter()
            .map(|(id, _)| format!("x'{}'", crate::bytes::hex_bytes(id)))
            .collect::<Vec<_>>()
            .join(", ");
        let retained: Vec<Value> = {
            let mut stmt = tx.prepare(&format!(
                "SELECT envelope FROM ops
                 WHERE stream_id = ?1
                   AND (inner_kind NOT IN ({in_list})
                        OR op_id IN (SELECT op_id FROM parked_ops)
                        OR op_id IN (SELECT op_id FROM pending_groups WHERE applied = 0))
                 ORDER BY inner_kind = 'identity.transition'
                          AND coalesce(target_id, x'') NOT IN ({followed}),
                          ts_ms, device_id, seq"
            ))?;
            let rows = stmt.query_map(params![&stream_id[..]], |r| r.get::<_, Vec<u8>>(0))?;
            rows.map(|r| r.map(Value::Bytes))
                .collect::<rusqlite::Result<_>>()?
        };
        let body = encode(&Value::Map(vec![
            (key(1), doc_state),
            (key(2), Value::Array(retained)),
        ]))?;

        let me = self.keychain.device_id();
        let digest = stream_digest(
            stream_id,
            &entries
                .iter()
                .map(|e| e.frontier_entry())
                .collect::<Vec<_>>(),
        );
        let mut nonce = [0u8; AEAD_NONCE_LEN];
        self.rng.fill_bytes(&mut nonce);
        let mut fields = vec![
            (key(1), Value::Bytes(stream_id.to_vec())),
            (key(2), int(u64::from(epoch))),
            (key(3), Value::Bytes(me.to_vec())),
            (key(4), int(now_ms)),
            (
                key(5),
                Value::Array(entries.iter().map(|e| e.to_value()).collect()),
            ),
            (key(6), Value::Bytes(digest.to_vec())),
            (key(7), Value::Bytes(self.keychain.cert_blob())),
            (key(8), Value::Bytes(nonce.to_vec())),
        ];
        let sealed = aead_seal_xchacha(
            &body_key(&stream_key),
            &nonce,
            &body,
            &bound(AAD_CONTEXT, &fields)?,
        )
        .map_err(|_| EngineError::Invalid("snapshot: the body could not be sealed".into()))?;
        fields.push((key(9), Value::Bytes(sealed)));
        let sig = self.keychain.sign_device(&bound(SIG_CONTEXT, &fields)?);
        fields.push((key(10), Value::Bytes(sig.to_vec())));
        let mut record = prefix().to_vec();
        record.extend_from_slice(&encode(&Value::Map(fields))?);
        // This replica's frontier reaches everything it ever joined, so its own
        // new record replaces the one held, whatever clock that one's writer had.
        tx.execute(
            "DELETE FROM stream_snapshots WHERE stream_id = ?1",
            params![&stream_id[..]],
        )?;
        store(tx, stream_id, &me, now_ms, &digest, &record)?;
        Ok(Some(record))
    }

    /// The latest snapshot record of `stream_id` this replica wrote or
    /// applied, verbatim.
    ///
    /// # Errors
    /// Storage failures.
    pub fn stream_snapshot(
        &self,
        db: &Db,
        stream_id: &[u8; 16],
    ) -> Result<Option<Vec<u8>>, EngineError> {
        Ok(db
            .conn()
            .query_row(
                "SELECT record FROM stream_snapshots WHERE stream_id = ?1",
                params![&stream_id[..]],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// The latest snapshot record of `stream_id` held here, where `device`
    /// wrote it.
    ///
    /// # Errors
    /// Storage failures.
    pub(super) fn snapshot_by(
        db: &Db,
        stream_id: &[u8; 16],
        device: &[u8; 16],
    ) -> Result<Option<Vec<u8>>, EngineError> {
        Ok(db
            .conn()
            .query_row(
                "SELECT record FROM stream_snapshots WHERE stream_id = ?1 AND generated_by = ?2",
                params![&stream_id[..], &device[..]],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Every stream whose latest snapshot record held here is one this
    /// replica wrote, with that record: what this replica may publish for
    /// the devices that need one (ADR-0068). A stream whose latest record
    /// another device wrote is left out, so a replica never re-publishes a
    /// record over the one it applied.
    ///
    /// # Errors
    /// Storage failures.
    pub fn own_stream_snapshots(&self, db: &Db) -> Result<Vec<StreamRecord>, EngineError> {
        let mut stmt = db.conn().prepare(
            "SELECT stream_id, record FROM stream_snapshots
             WHERE generated_by = ?1 ORDER BY stream_id",
        )?;
        let rows = stmt.query_map(params![&self.keychain.device_id()[..]], |r| {
            Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (stream, record) = row?;
            if let Ok(stream) = <[u8; 16]>::try_from(stream.as_slice()) {
                out.push((stream, record));
            }
        }
        Ok(out)
    }

    /// Whether `record`, one this replica wrote, covers an op of its own that
    /// the relay has not acknowledged. No other device can hold such an op, so
    /// a record that covers it is not published until it is acknowledged: were
    /// this device never to return, no device could cover that record again.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn covers_unsent(
        &self,
        db: &Db,
        stream_id: &[u8; 16],
        record: &[u8],
    ) -> Result<bool, EngineError> {
        let me = self.keychain.device_id();
        let Some(first) = self.first_unsent(db, stream_id)? else {
            return Ok(false);
        };
        Ok(parse(record)?
            .entries
            .iter()
            .any(|e| e.device == me && e.floor.seq >= first))
    }

    /// The signing key of a snapshot's writer: its cert as this vault holds
    /// it, or the carried cert once it verifies under an identity on this
    /// account's chain, as a self-published cert would.
    ///
    /// A carried cert is refused as [`SnapshotRefusal::Unverified`] whatever is
    /// wrong with it, because it is not read at all once this vault holds the
    /// writer's.
    fn snapshot_signer(&self, db: &Db, rec: &Record) -> Result<[u8; 32], EngineError> {
        if let Some(held) = Self::lookup_device_cert(db, &rec.generated_by)? {
            let cert = DeviceCert::from_cbor(&held)
                .map_err(|_| EngineError::Invalid("snapshot: stored cert".into()))?;
            return Ok(cert.body.d_s_pub);
        }
        let unverified = |why: &str| refused(SnapshotRefusal::Unverified, why);
        let cert = DeviceCert::from_cbor(&rec.cert).map_err(|_| unverified("cert"))?;
        let chain = self.chain_identities(db.conn())?;
        if !chain
            .iter()
            .any(|(id, pk)| cert.verify_binding(pk, id).is_ok())
        {
            return Err(unverified(
                "the writer's cert verifies under no identity here",
            ));
        }
        if cert.body.device_id != rec.generated_by {
            return Err(unverified("the cert names another device"));
        }
        Ok(cert.body.d_s_pub)
    }

    /// Steps 2 and 3 of the module docs: `rec` is signed by its writer, whom
    /// this replica does not hold as revoked, and its digest is its
    /// frontier's.
    fn check_writer(&self, db: &Db, rec: &Record) -> Result<(), EngineError> {
        self.check_signature(db, rec)?;
        if self.is_revoked(db.conn(), &rec.generated_by)? {
            return Err(refused(
                SnapshotRefusal::RevokedWriter,
                "the writer is revoked",
            ));
        }
        Ok(())
    }

    /// [`Self::check_writer`], whether or not the writer is revoked.
    fn check_signature(&self, db: &Db, rec: &Record) -> Result<(), EngineError> {
        let d_s_pub = self.snapshot_signer(db, rec)?;
        rec.verify(&d_s_pub).map_err(|e| {
            // The id names its key ([`SnapshotRefusal::Forged`]). A cert that
            // pairs an id with another key vouches for neither.
            if device_id_from_pub(&d_s_pub) == rec.generated_by {
                e
            } else {
                refused(
                    SnapshotRefusal::Unverified,
                    "the id is not of the cert's key",
                )
            }
        })
    }

    /// Put the `retained` ops of a record through the receive path, which
    /// verifies each on its own, and append their events to `events`. One that
    /// is refused is tried again after the rest, because a cert or an identity
    /// arrives in the same list as the ops it vouches for, and does not keep
    /// the others from being read.
    ///
    /// # Errors
    /// What the ops that still do not apply wait for, the longest wait first:
    /// a cert ([`EngineError::UnknownDevice`]), a key, the clock, or a check
    /// ([`SnapshotRefusal`]). Storage failures.
    fn read_retained(
        &self,
        db: &mut Db,
        retained: &[Vec<u8>],
        events: &mut Vec<DomainEvent>,
    ) -> Result<(), EngineError> {
        let mut pending: Vec<&Vec<u8>> = retained.iter().collect();
        loop {
            let mut left = Vec::new();
            let mut refusals = Vec::new();
            for &env in &pending {
                match self.apply_remote_all(db, env) {
                    Ok(ev) => events.extend(ev),
                    Err(
                        e @ (EngineError::UnknownDevice
                        | EngineError::RemoteOpWrongKey
                        | EngineError::RemoteOpInvalid(_)),
                    ) => {
                        left.push(env);
                        refusals.push(self.retained_refusal(env, e));
                    }
                    Err(e) => return Err(e),
                }
            }
            if left.len() == pending.len() {
                let rank = |e: &EngineError| match e {
                    EngineError::SnapshotRefused { kind, .. } => match kind.revised_by() {
                        RevisedBy::Key => 1,
                        RevisedBy::Time => 2,
                        RevisedBy::VaultMeta | RevisedBy::Nothing => 3,
                    },
                    _ => 0,
                };
                return refusals.into_iter().min_by_key(rank).map_or(Ok(()), Err);
            }
            pending = left;
        }
    }

    /// `e`, the receive path's refusal of the retained op `envelope`, as the
    /// record's.
    fn retained_refusal(&self, envelope: &[u8], e: EngineError) -> EngineError {
        let kind = match e {
            EngineError::RemoteOpWrongKey => SnapshotRefusal::WrongKey,
            EngineError::RemoteOpInvalid(_)
                if decode_envelope(envelope).is_ok_and(|env| self.is_ahead(&env)) =>
            {
                SnapshotRefusal::ClockAhead
            }
            EngineError::RemoteOpInvalid(_) => SnapshotRefusal::Unverified,
            e => return e,
        };
        refused(kind, format!("a retained op: {e}"))
    }

    /// Whether `env` is stamped further ahead of this device's clock than the
    /// receive path admits.
    fn is_ahead(&self, env: &OpEnvelope) -> bool {
        env.hlc.physical_ms > self.clock.now_ms().saturating_add(MAX_DRIFT_MS)
    }

    /// Whether `envelope`, an op the receive path refused with `e` and so
    /// neither logged nor deferred, may apply when it is delivered again: its
    /// key, its author's cert, the identity that cert is of, or the time was
    /// missing, or this vault failed and not the op. Only one that is damaged
    /// never does.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn may_apply_later(
        &self,
        db: &Db,
        envelope: &[u8],
        e: &EngineError,
    ) -> Result<bool, EngineError> {
        Ok(match e {
            // An author with no cert here is one whose cert was refused, which
            // is also how a cert under an identity not heard of yet comes back.
            // One whose stored cert does not read is this vault's damage.
            EngineError::RemoteOpInvalid(_) => match decode_envelope(envelope) {
                Ok(env) => {
                    self.is_ahead(&env)
                        || Self::lookup_device_cert(db, &env.device_id)?
                            .is_none_or(|cert| DeviceCert::from_cbor(&cert).is_err())
                }
                Err(_) => false,
            },
            _ => true,
        })
    }

    /// Read what `rec`, a record of the vault-meta stream whose writer this
    /// replica refuses, carries of what others signed: the certs, identities
    /// and revocations its writer is judged by can be in it and nowhere else
    /// the relay still has. Each op is verified by its own author's signature,
    /// as one from the relay is, so reading it trusts the record's writer with
    /// nothing. Neither the state nor the frontier the record states is used,
    /// and its writer is judged again after.
    ///
    /// Nothing is read of a record that does not open yet, or that a newer
    /// build wrote, which is refused whole ([`Self::meta_record_read`] then says
    /// it was not read).
    fn read_refused(
        &self,
        db: &mut Db,
        rec: &Record,
        events: &mut Vec<DomainEvent>,
    ) -> Result<(), EngineError> {
        let keys = self.keychain.stream_keys_at(&rec.stream_id, rec.epoch);
        let (doc_state, retained) = match rec.open_body(&keys) {
            Ok(body) => body,
            Err(EngineError::SnapshotRefused {
                kind: SnapshotRefusal::WrongKey,
                ..
            }) => {
                self.note_lacked((rec.stream_id, rec.epoch), keys.len());
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        if refuse_newer_doc_state(&doc_state).is_err() {
            return Ok(());
        }
        match self.read_retained(db, &retained, events) {
            // The refusal of the record is its writer's.
            Err(EngineError::UnknownDevice | EngineError::SnapshotRefused { .. }) => Ok(()),
            read => read,
        }
    }

    /// Whether `record` is one of the vault-meta stream and this replica holds
    /// every op it carries, applied or parked: there is nothing another device
    /// signed in it left to read. `false` where it cannot be opened.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn meta_record_read(&self, db: &Db, record: &[u8]) -> Result<bool, EngineError> {
        let Ok(rec) = parse(record) else {
            return Ok(false);
        };
        if rec.stream_id != META_STREAM {
            return Ok(false);
        }
        let keys = self.keychain.stream_keys_at(&rec.stream_id, rec.epoch);
        let Ok((_, retained)) = rec.open_body(&keys) else {
            return Ok(false);
        };
        for envelope in &retained {
            match decode_envelope(envelope) {
                Ok(env) if held_or_covered(db.conn(), &env)? => {}
                _ => return Ok(false),
            }
        }
        Ok(true)
    }

    /// `apply_snapshot_into`, from a relay that cannot say how far it
    /// reaches. Returns the events too. For the fuzzer and tests: a session asks
    /// the relay (`RelayReach`).
    ///
    /// # Errors
    /// Those of `apply_snapshot_into`.
    pub fn apply_snapshot(
        &self,
        db: &mut Db,
        record: &[u8],
    ) -> Result<(SnapshotApplied, Vec<DomainEvent>), EngineError> {
        let mut events = Vec::new();
        let outcome = self.apply_snapshot_into(db, record, &RelayReach::NoRoute, &mut events)?;
        Ok((outcome, events))
    }

    /// Apply a snapshot record: check it (see the module docs), apply the
    /// retained ops it carries through the ordinary receive path, then join
    /// its state into this replica's and raise each frontier device's floor
    /// to its entry, or not at all where `reach` does not vouch for that. Returns
    /// what happened. The events the caller would broadcast are appended to
    /// `events`, with those of the ops a refused record carried.
    ///
    /// Applying a record twice, or one older than what this replica holds, is
    /// harmless: the join is idempotent and a floor never falls.
    ///
    /// A device's cert travels in the vault-meta stream, so a device that
    /// holds none of them applies that stream's snapshot first. A record of
    /// that stream can carry what its own writer is judged by, such as the
    /// withdrawal of its revocation. So where the writer of one is refused,
    /// the ops it carries are read first, each on its author's signature, and
    /// the writer is judged again.
    ///
    /// # Errors
    /// [`EngineError::SnapshotRefused`] for a record that is malformed, forged,
    /// from a revoked writer, or of a history that disagrees with this
    /// replica's, and for one it cannot check yet ([`SnapshotRefusal`]);
    /// [`EngineError::NewerBuild`] for one a newer build wrote that this build
    /// cannot read, of which nothing was applied;
    /// [`EngineError::UnknownDevice`] when a carried op's writer has no cert
    /// here yet, in which case no floor rose and the record can be applied
    /// again; storage failures.
    pub(crate) fn apply_snapshot_into(
        &self,
        db: &mut Db,
        record: &[u8],
        reach: &RelayReach,
        events: &mut Vec<DomainEvent>,
    ) -> Result<SnapshotApplied, EngineError> {
        let rec = parse(record)?;
        // Whether the ops the record carries taught this vault who its writer
        // is. The record then says something new even where those ops are all
        // of it.
        let mut taught = false;
        match self.check_writer(db, &rec) {
            Ok(()) => {}
            Err(EngineError::SnapshotRefused { kind, .. })
                if rec.stream_id == META_STREAM && kind.revised_by() == RevisedBy::VaultMeta =>
            {
                self.read_refused(db, &rec, events)?;
                self.check_writer(db, &rec)?;
                taught = true;
            }
            Err(e) => return Err(e),
        }
        let keys = self.keychain.stream_keys_at(&rec.stream_id, rec.epoch);
        if keys.is_empty() {
            self.note_lacked((rec.stream_id, rec.epoch), 0);
            return Ok(SnapshotApplied::NoKey);
        }
        let (doc_state, retained) = rec.open_body(&keys).inspect_err(|e| {
            if matches!(
                e,
                EngineError::SnapshotRefused {
                    kind: SnapshotRefusal::WrongKey,
                    ..
                }
            ) {
                self.note_lacked((rec.stream_id, rec.epoch), keys.len());
            }
        })?;

        // 5. Against this replica's own history, and whether it adds anything.
        let now_ms = self.clock.now_ms();
        if !in_tx(db, |tx| adds(tx, &rec, now_ms))? && !taught {
            return Ok(SnapshotApplied::Covered);
        }
        // Before any op it carries is applied: a record is refused whole.
        refuse_newer_doc_state(&doc_state)?;
        self.observe_frontier(&rec)?;

        // A writer whose cert is in another stream, the vault-meta stream's,
        // may not be known yet. No floor rises on a refusal; the record is
        // applied again once what it waits for has arrived.
        self.read_retained(db, &retained, events)?;
        let mut missing = 0;
        for env in &retained {
            let env = decode_envelope(env).map_err(|_| malformed("retained op"))?;
            if !held_or_covered(db.conn(), &env)? {
                missing += 1;
            }
        }
        if missing > 0 {
            return Ok(SnapshotApplied::Pending { missing });
        }

        let body = Body {
            doc_state: &doc_state,
            retained: &retained,
        };
        let (joined, raised) = in_tx(db, |tx| {
            let beyond = self.beyond(tx, &rec, reach)?;
            if beyond.is_empty() {
                let keys = LogKeys::Account;
                let joined = self.join_record(tx, keys, &rec, body, record, now_ms)?;
                return Ok((joined, true));
            }
            // Not kept as the stream's latest: it says more than is believed.
            let kept = rec.believed(&beyond);
            let mut raised = false;
            for e in &kept {
                raised |= cursor(tx, &rec.stream_id, &e.device)? < e.floor.seq;
            }
            let joined = self.join_state(tx, LogKeys::Account, &rec, &kept, body, now_ms)?;
            note_beyond(tx, &rec, &beyond)?;
            Ok((joined, raised))
        })?;
        events.extend(joined.1);
        if !raised {
            return Ok(SnapshotApplied::Covered);
        }
        tracing::info!(
            ev = "core.snapshot.applied",
            stream_h = hex_short(&rec.stream_id),
            sender_h = hex_short(&rec.generated_by),
            n_retained = retained.len(),
            "a snapshot was joined and the stream's floors rose to its frontier"
        );
        Ok(SnapshotApplied::Applied {
            entities: joined.0,
            retained: retained.len(),
        })
    }

    /// Join `rec`'s state, `doc_state`, into the vault `tx` writes, raise each
    /// frontier device's floor and cursor to its entry, keep `record` as the
    /// stream's latest, and fold every group the join completed, opened
    /// under `keys`. Returns the entities re-projected and the events.
    fn join_record(
        &self,
        tx: &Transaction<'_>,
        keys: LogKeys<'_>,
        rec: &Record,
        body: Body<'_>,
        record: &[u8],
        now_ms: u64,
    ) -> Result<(usize, Vec<DomainEvent>), EngineError> {
        let joined = self.join_state(tx, keys, rec, &rec.entries, body, now_ms)?;
        store(
            tx,
            &rec.stream_id,
            &rec.generated_by,
            rec.generated_at_ms,
            &rec.digest,
            record,
        )?;
        Ok(joined)
    }

    /// Join `rec`'s state into the vault `tx` writes, raise the floor and the
    /// cursor of each device of `entries` to its entry, and fold every group
    /// the join completed. Returns the entities re-projected and the events.
    fn join_state(
        &self,
        tx: &Transaction<'_>,
        keys: LogKeys<'_>,
        rec: &Record,
        entries: &[Entry],
        body: Body<'_>,
        now_ms: u64,
    ) -> Result<(usize, Vec<DomainEvent>), EngineError> {
        let stream_id = rec.stream_id;
        let entities = join_stream_state(tx, body.doc_state).map_err(|e| match e {
            // Its writer signed a `doc_state` this build's version of the
            // format does not allow.
            EngineError::Invalid(why) => malformed(&why),
            e => e,
        })?;
        // The replica of a share signs nothing and tells nobody what it holds.
        let lacking = match keys {
            LogKeys::Account => lacking(tx, &stream_id, &rec.entries, body)?,
            LogKeys::Share(_) => BTreeSet::new(),
        };
        for e in entries {
            note_passed_by(tx, &stream_id, e, now_ms)?;
            let floor = if lacking.contains(&e.device) {
                own_root(tx, &stream_id, e, now_ms)?
            } else {
                e.floor
            };
            if raise_floor(tx, &stream_id, &e.device, &floor)? {
                settle_below_floor(tx, &stream_id, &e.device, &floor, now_ms)?;
            }
            upsert_sync_cursor(tx, &stream_id, &e.device, now_ms)?;
            if floor.root != e.floor.root {
                note_other(tx, &stream_id, &rec.generated_by, e, &floor.root, now_ms)?;
            }
        }
        // A place that is not believed, or that another chain has: only the pin is to
        // get what the record lacks.
        for device in &lacking {
            if !entries.iter().any(|e| e.device == *device) {
                note_lacking(tx, &stream_id, device)?;
            }
        }
        if let Some(own) = rec.entries.iter().find(|e| e.device == rec.generated_by) {
            settle_by_writer(tx, &stream_id, &own.device, own.floor.seq)?;
        }
        let mut events: Vec<DomainEvent> =
            entities.iter().map(|t| DomainEvent::Updated(*t)).collect();
        // The join can bring the last members a held group was waiting for,
        // as versions whose ops were compacted away.
        events.extend(
            self.complete_ready_groups(tx, keys)?
                .into_iter()
                .map(|(t, e)| event_of(t, e)),
        );
        Ok((entities.len(), events))
    }

    /// Read the owner's snapshot record of a Stream shared with this account
    /// under the share's `keys` (ADR-0074 §6): its outer fields, and its body
    /// opened under the key held at its epoch. `Ok(None)` when no key is held
    /// at that epoch.
    ///
    /// Nothing is verified yet but the AEAD tag: the writer's cert may be
    /// among the retained ops the body carries, so the caller reads those
    /// through the share's reader first and then joins the record with
    /// [`Self::join_shared_snapshot`], which checks the signature.
    ///
    /// # Errors
    /// [`EngineError::SnapshotRefused`] for a record that is malformed, or whose
    /// body does not open under the held key.
    pub(crate) fn open_shared_snapshot(
        record: &[u8],
        keys: &ShareKeys,
    ) -> Result<Option<SharedSnapshot>, EngineError> {
        let rec = parse(record)?;
        let Some(key) = keys.keys.get(&rec.epoch) else {
            return Ok(None);
        };
        let (doc_state, retained) = rec.open_body(std::slice::from_ref(key))?;
        // As in `apply_snapshot`, before the caller applies any op it carries.
        refuse_newer_doc_state(&doc_state)?;
        Ok(Some(SharedSnapshot {
            rec,
            doc_state,
            retained,
        }))
    }

    /// Join `snap`, read from `record` by [`Self::open_shared_snapshot`],
    /// into a share's `replica`, as [`Self::apply_snapshot_into`] joins one into
    /// the vault: the signature is checked under the writer `keys` believe,
    /// the frontier against the replica's own chain, and the replica's floors
    /// and cursors rise to it. Its held groups are completed under `keys`.
    ///
    /// One whose frontier the replica reaches has only its state joined
    /// ([`SnapshotApplied::Covered`]).
    ///
    /// `waiting` is how many of the retained ops the caller could not apply
    /// yet and may still: while any is, nothing is joined and no floor rises
    /// ([`SnapshotApplied::Pending`]). `unread` is the retained ops only a
    /// newer build may read; one the replica neither logged nor covers refuses
    /// the record, before any wait. The owner's clock is not observed and
    /// nothing is broadcast: the replica is read-only (ADR-0076 §3).
    ///
    /// # Errors
    /// [`EngineError::UnknownDevice`] when the share believes no cert of its
    /// writer; [`EngineError::SnapshotRefused`] for a forged record or one of a
    /// history the replica's disagrees with; [`EngineError::NewerBuild`] for
    /// one that retains an op only a newer build reads; storage failures.
    pub(crate) fn join_shared_snapshot(
        &self,
        replica: &mut Db,
        keys: &ShareKeys,
        snap: &SharedSnapshot,
        record: &[u8],
        waiting: usize,
        unread: &[Vec<u8>],
    ) -> Result<SnapshotApplied, EngineError> {
        let rec = &snap.rec;
        let d_s_pub = keys
            .writers
            .get(&rec.generated_by)
            .ok_or(EngineError::UnknownDevice)?;
        rec.verify(d_s_pub)?;
        let now_ms = self.clock.now_ms();
        if !in_tx(replica, |tx| adds(tx, rec, now_ms))? {
            // Its state can still have the other side of a fork, which no frontier
            // states (ADR-0084 §3).
            if waiting == 0 && unread.is_empty() {
                let (keys, body) = (LogKeys::Share(keys), snap.body());
                in_tx(replica, |tx| {
                    self.join_state(tx, keys, rec, &rec.entries, body, now_ms)
                })?;
            }
            return Ok(SnapshotApplied::Covered);
        }
        for envelope in unread {
            let env = decode_envelope(envelope).map_err(|_| malformed("retained op"))?;
            if !held_or_covered(replica.conn(), &env)? {
                return Err(EngineError::NewerBuild("retained op"));
            }
        }
        if waiting > 0 {
            return Ok(SnapshotApplied::Pending { missing: waiting });
        }
        let (entities, _) = in_tx(replica, |tx| {
            self.join_record(tx, LogKeys::Share(keys), rec, snap.body(), record, now_ms)
        })?;
        Ok(SnapshotApplied::Applied {
            entities,
            retained: snap.retained.len(),
        })
    }
}

/// A shared Stream's snapshot record, its body opened and its signature not
/// yet checked ([`Engine::open_shared_snapshot`]).
pub(crate) struct SharedSnapshot {
    rec: Record,
    doc_state: Value,
    /// The ops the record carries whose effect is not in its state, verbatim.
    pub(crate) retained: Vec<Vec<u8>>,
}

impl SharedSnapshot {
    fn body(&self) -> Body<'_> {
        Body {
            doc_state: &self.doc_state,
            retained: &self.retained,
        }
    }

    /// The Stream it is a snapshot of.
    pub(crate) const fn stream_id(&self) -> [u8; 16] {
        self.rec.stream_id
    }
}

/// Whether the record `own` reaches at least as far as `pinned` for every
/// device in its frontier, so that replacing `pinned` with it loses nothing.
///
/// A frontier travels in clear, so this needs no key, and nothing vouches for
/// it: `false` says only that `pinned` has to be read. Bytes that are no record,
/// and a record of another stream, are always covered: neither catches a device
/// up on this one. A record of a newer format never is, since this build cannot
/// say what it holds.
pub(crate) fn covers(own: &[u8], pinned: &[u8]) -> bool {
    let pinned = match parse(pinned) {
        Ok(rec) => rec,
        Err(EngineError::SnapshotRefused { .. }) => return true,
        Err(_) => return false,
    };
    let Ok(own) = parse(own) else {
        return false;
    };
    pinned.stream_id != own.stream_id
        || pinned.entries.iter().all(|p| {
            own.entries
                .iter()
                .any(|o| o.device == p.device && o.floor.seq >= p.floor.seq)
        })
}

/// Note each place of `beyond` in `rec` as one its writer says is missing here,
/// as a digest does that reaches further than this replica.
fn note_beyond(
    tx: &Transaction<'_>,
    rec: &Record,
    beyond: &BTreeSet<[u8; 16]>,
) -> rusqlite::Result<()> {
    for e in rec.entries.iter().filter(|e| beyond.contains(&e.device)) {
        tracing::warn!(
            ev = "core.snapshot.place_not_believed",
            stream_h = hex_short(&rec.stream_id),
            sender_h = hex_short(&rec.generated_by),
            subject_h = hex_short(&e.device),
            seq = e.floor.seq,
            "a snapshot record says it has ops of a device that the relay never had"
        );
        claim_missing(tx, &rec.stream_id, &rec.generated_by, &e.frontier_entry())?;
    }
    Ok(())
}

/// How far `record` says it reaches, or `None` where it is no record of
/// `stream_id` this build can read. As in [`covers`], nothing vouches for it.
pub(crate) fn snapshot_reach(record: &[u8], stream_id: &[u8; 16]) -> Option<Reach> {
    let rec = parse(record)
        .ok()
        .filter(|rec| rec.stream_id == *stream_id)?;
    Some(
        rec.entries
            .iter()
            .map(|e| (e.device, e.floor.seq))
            .collect(),
    )
}

/// Whether the log `conn` reads holds the op at `env`'s position, applied or
/// parked, or its floor covers it. A position its own floor covers was folded
/// here, and the receive path drops an op there as the duplicate it is.
fn held_or_covered(conn: &Connection, env: &OpEnvelope) -> rusqlite::Result<bool> {
    let held: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM ops WHERE stream_id = ?1 AND device_id = ?2 AND seq = ?3)",
        params![
            &env.stream_id[..],
            &env.device_id[..],
            i64::try_from(env.seq).unwrap_or(i64::MAX)
        ],
        |r| r.get(0),
    )?;
    Ok(held || env.seq <= floor_seq(conn, &env.stream_id, &env.device_id)?)
}

/// This replica's frontier in `stream_id` as a record states it. `None`
/// where it holds nothing of the stream, or not enough to state it.
fn held_entries(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    now_ms: u64,
) -> Result<Option<Vec<Entry>>, EngineError> {
    let mut entries = Vec::new();
    for e in frontier(tx, stream_id, now_ms)? {
        let Some(op_hash) = held_op_hash(tx, stream_id, &e.device_id, e.seq)? else {
            return Ok(None);
        };
        let row: Option<(Vec<u8>, i64)> = tx
            .query_row(
                "SELECT envelope, ts_ms FROM ops
                 WHERE stream_id = ?1 AND device_id = ?2 AND seq = ?3",
                params![
                    &stream_id[..],
                    &e.device_id[..],
                    i64::try_from(e.seq).unwrap_or(i64::MAX)
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let hlc = match row {
            Some((envelope, ts_ms)) => decode_envelope(&envelope).map_or(
                Hlc {
                    physical_ms: u64::try_from(ts_ms).unwrap_or(0),
                    logical: 0,
                },
                |env| env.hlc,
            ),
            None => match floor_of(tx, stream_id, &e.device_id)? {
                Some(f) if f.seq == e.seq => f.hlc,
                _ => return Ok(None),
            },
        };
        entries.push(Entry {
            device: e.device_id,
            floor: Floor {
                seq: e.seq,
                op_hash,
                root: e.root,
                hlc,
            },
        });
    }
    Ok((!entries.is_empty()).then_some(entries))
}

/// Step 5 of the module docs: whether `rec` holds anything the vault `tx`
/// writes lacks, refusing one whose frontier disagrees with its own chain.
fn adds(tx: &Transaction<'_>, rec: &Record, now_ms: u64) -> Result<bool, EngineError> {
    let entries = || rec.entries.iter().map(|e| e.frontier_entry());
    if !disagreeing(tx, &rec.stream_id, entries(), now_ms)?.is_empty() {
        return Err(refused(
            SnapshotRefusal::OtherHistory,
            "its frontier disagrees with this replica's chain",
        ));
    }
    let mut adds = false;
    for e in entries() {
        adds |= cursor(tx, &rec.stream_id, &e.device_id)? < e.seq;
    }
    Ok(adds)
}

/// Run `f` in one transaction, rolling it back on any error and carrying an
/// [`EngineError`] out as itself rather than as the storage error the
/// transaction closure has to speak.
pub(super) fn in_tx<R>(
    db: &mut Db,
    f: impl FnOnce(&Transaction<'_>) -> Result<R, EngineError>,
) -> Result<R, EngineError> {
    db.with_tx(|tx| f(tx).map_err(to_sql)).map_err(|e| match e {
        DbError::Sqlite(rusqlite::Error::ToSqlConversionFailure(b)) => {
            match b.downcast::<EngineError>() {
                Ok(e) => *e,
                Err(b) => EngineError::Invalid(b.to_string()),
            }
        }
        other => other.into(),
    })
}

/// Keep `record` as `stream_id`'s latest snapshot, unless the one held was
/// written later.
fn store(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    generated_by: &[u8; 16],
    generated_at_ms: u64,
    digest: &[u8; 32],
    record: &[u8],
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO stream_snapshots (stream_id, generated_by, generated_at_ms, digest, record)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(stream_id) DO UPDATE SET
           generated_by = excluded.generated_by, generated_at_ms = excluded.generated_at_ms,
           digest = excluded.digest, record = excluded.record
         WHERE excluded.generated_at_ms >= stream_snapshots.generated_at_ms",
        params![
            &stream_id[..],
            &generated_by[..],
            i64::try_from(generated_at_ms).unwrap_or(i64::MAX),
            &digest[..],
            record
        ],
    )?;
    Ok(())
}

/// The record parser runs on relay bytes before any signature is checked,
/// so it is held to: every input yields a record or a malformed one's refusal,
/// and nothing panics.
#[cfg(test)]
impl Engine {
    /// `record`, one this engine wrote, with its `doc_state` changed by
    /// `change`, sealed and signed again: what a build that writes another
    /// `doc_state` would have published.
    pub(crate) fn resealed_snapshot(
        &self,
        record: &[u8],
        change: impl FnOnce(&mut Vec<(Value, Value)>),
    ) -> Vec<u8> {
        self.resealed_body(record, |doc, _| change(doc))
    }

    /// [`Self::resealed_snapshot`], where `change` may also change the
    /// retained envelopes.
    pub(crate) fn resealed_body(
        &self,
        record: &[u8],
        change: impl FnOnce(&mut Vec<(Value, Value)>, &mut Vec<Vec<u8>>),
    ) -> Vec<u8> {
        let rec = parse(record).unwrap();
        let keys = self.keychain.stream_keys_at(&rec.stream_id, rec.epoch);
        let (mut doc, mut retained) = rec.open_body(&keys).unwrap();
        change(doc.as_map_mut().unwrap(), &mut retained);
        let body = encode(&Value::Map(vec![
            (key(1), doc),
            (
                key(2),
                Value::Array(retained.into_iter().map(Value::Bytes).collect()),
            ),
        ]))
        .unwrap();
        let mut fields = rec.through(8);
        let aad = bound(AAD_CONTEXT, &fields).unwrap();
        let sealed = keys
            .iter()
            .find(|k| aead_open_xchacha(&body_key(k), &rec.nonce, &rec.body, &aad).is_ok())
            .map(|k| aead_seal_xchacha(&body_key(k), &rec.nonce, &body, &aad).unwrap())
            .unwrap();
        fields.push((key(9), Value::Bytes(sealed)));
        self.signed_fields(fields)
    }

    /// `record`, one this engine wrote, claiming to be sealed at `epoch`, with
    /// the `seq` and root of each frontier device as `claim` changes them, and
    /// signed again. Its body is sealed again as it was.
    pub(crate) fn reclaimed_snapshot(
        &self,
        record: &[u8],
        epoch: u32,
        claim: impl Fn(&[u8; 16], &mut u64, &mut [u8; 32]),
    ) -> Vec<u8> {
        let mut rec = parse(record).unwrap();
        let keys = self.keychain.stream_keys_at(&rec.stream_id, rec.epoch);
        let old = bound(AAD_CONTEXT, &rec.through(8)).unwrap();
        for e in &mut rec.entries {
            claim(&e.device, &mut e.floor.seq, &mut e.floor.root);
        }
        let claimed: Vec<_> = rec.entries.iter().map(|e| e.frontier_entry()).collect();
        let entries = Value::Array(rec.entries.iter().map(|e| e.to_value()).collect());
        let digest = stream_digest(&rec.stream_id, &claimed);
        let mut fields = rec.through(8);
        for (k, v) in &mut fields {
            match as_u64(k) {
                Some(2) => *v = int(u64::from(epoch)),
                Some(5) => *v = entries.clone(),
                Some(6) => *v = Value::Bytes(digest.to_vec()),
                _ => {}
            }
        }
        let new = bound(AAD_CONTEXT, &fields).unwrap();
        let sealed = keys
            .iter()
            .find_map(|k| {
                let body = aead_open_xchacha(&body_key(k), &rec.nonce, &rec.body, &old).ok()?;
                aead_seal_xchacha(&body_key(k), &rec.nonce, &body, &new).ok()
            })
            .unwrap();
        fields.push((key(9), Value::Bytes(sealed)));
        self.signed_fields(fields)
    }

    /// The record of `fields`, a record's fields 1 to 9, under this device's
    /// signature.
    fn signed_fields(&self, mut fields: Vec<(Value, Value)>) -> Vec<u8> {
        let sig = self
            .keychain
            .sign_device(&bound(SIG_CONTEXT, &fields).unwrap());
        fields.push((key(10), Value::Bytes(sig.to_vec())));
        let mut out = prefix().to_vec();
        out.extend_from_slice(&encode(&Value::Map(fields)).unwrap());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn bytes(n: usize, b: u8) -> Value {
        Value::Bytes(vec![b; n])
    }

    /// The outer fields of a record `snapshot_record` would write, with one
    /// frontier entry. Nothing in it verifies; `parse` does not ask.
    fn fields() -> Vec<(Value, Value)> {
        let entry = Value::Array(vec![
            bytes(16, 4),
            int(3),
            bytes(32, 5),
            bytes(32, 6),
            int(1_700_000_000_000),
            int(2),
        ]);
        vec![
            (key(1), bytes(16, 1)),
            (key(2), int(7)),
            (key(3), bytes(16, 2)),
            (key(4), int(1_700_000_000_001)),
            (key(5), Value::Array(vec![entry])),
            (key(6), bytes(32, 3)),
            (key(7), bytes(40, 8)),
            (key(8), bytes(AEAD_NONCE_LEN, 9)),
            (key(9), bytes(64, 10)),
            (key(10), bytes(64, 11)),
        ]
    }

    fn record(fields: Vec<(Value, Value)>) -> Vec<u8> {
        let mut out = prefix().to_vec();
        out.extend_from_slice(&encode(&Value::Map(fields)).unwrap());
        out
    }

    /// The outer format's version decides who can read a record: a greater one
    /// is a newer build's, and an update reads it; a lesser one never was.
    #[test]
    fn only_a_greater_format_version_is_a_newer_builds() {
        let at = |v| {
            let mut out = record(fields());
            write_prefix(&mut out, MagicKind::Snapshot, v);
            parse(&out)
        };
        assert!(at(SNAPSHOT_FORMAT_V).is_ok());
        assert!(matches!(
            at(SNAPSHOT_FORMAT_V + 1),
            Err(EngineError::NewerBuild(_))
        ));
        assert!(is_invalid(&at(SNAPSHOT_FORMAT_V - 1)));
    }

    fn is_invalid<T>(r: &Result<T, EngineError>) -> bool {
        matches!(
            r,
            Err(EngineError::SnapshotRefused {
                kind: SnapshotRefusal::Malformed,
                ..
            })
        )
    }

    #[test]
    fn a_well_formed_record_parses_into_its_fields() {
        let rec = parse(&record(fields())).unwrap();
        assert_eq!(rec.stream_id, [1; 16]);
        assert_eq!(rec.epoch, 7);
        assert_eq!(rec.generated_by, [2; 16]);
        assert_eq!(rec.generated_at_ms, 1_700_000_000_001);
        assert_eq!(rec.entries.len(), 1);
        assert_eq!(rec.entries[0].device, [4; 16]);
        assert_eq!(rec.entries[0].floor.seq, 3);
        assert_eq!(rec.digest, [3; 32]);
        assert_eq!(rec.sig, [11; 64]);
    }

    /// Each field is required, and a field of the wrong width is refused.
    #[test]
    fn a_missing_or_misshapen_field_is_invalid() {
        for n in 1..=10 {
            let without: Vec<_> = fields()
                .into_iter()
                .filter(|(k, _)| as_u64(k) != Some(n))
                .collect();
            assert!(is_invalid(&parse(&record(without))), "field {n} absent");
            let mut wrong = fields();
            wrong[usize::try_from(n - 1).unwrap()].1 = Value::Text("x".into());
            assert!(is_invalid(&parse(&record(wrong))), "field {n} misshapen");
        }
    }

    proptest! {
        /// Any bytes at all, with or without a snapshot prefix.
        #[test]
        fn arbitrary_bytes_are_invalid_or_a_record(
            body in proptest::collection::vec(any::<u8>(), 0..512),
            prefixed in any::<bool>(),
        ) {
            let mut input = if prefixed { prefix().to_vec() } else { Vec::new() };
            input.extend_from_slice(&body);
            let r = parse(&input);
            prop_assert!(r.is_ok() || is_invalid(&r));
        }

        /// A well-formed record with one byte replaced, or cut short.
        #[test]
        fn a_mutated_record_is_invalid_or_a_record(
            at in any::<proptest::sample::Index>(),
            byte in any::<u8>(),
            cut in any::<bool>(),
        ) {
            let mut input = record(fields());
            let i = at.index(input.len());
            if cut {
                input.truncate(i);
                prop_assert!(is_invalid(&parse(&input)));
            } else {
                input[i] = byte;
                let r = parse(&input);
                // The version is in the magic prefix; a greater one is a newer
                // build's (ADR-0083 §4).
                let newer = i < MAGIC_LEN && matches!(r, Err(EngineError::NewerBuild(_)));
                prop_assert!(r.is_ok() || newer || is_invalid(&r));
            }
        }
    }
}
