//! Applying an op of a shared Stream in the recipient's replica of it
//! (ADR-0076 §3).
//!
//! The replica is a vault database of its own per held share, migrated to
//! the account's schema, so the fold and the queries run on it as they run
//! on the account's vault. What reaches it was verified and opened by
//! `Core::read_held` under the share's own trust roots, the writer certs in
//! the Stream and the held share keys, never this account's devices or
//! `stream_keys`. So this path skips what `apply_remote` resolves from the
//! account: the signer lookup, the Stream-key cache and the deferral of an
//! op whose key has not arrived.
//!
//! It is also read-only in the sense ADR-0076 §3 means: nothing here
//! touches the account's keychain, clock, op log or outbox. In particular:
//!
//! - A control op is logged and folds nothing. A key envelope, a device
//!   cert or a revocation in the owner's Stream is the owner's account's
//!   business, and folding it would put it in a keychain or a device table
//!   this account reads.
//! - The owner's HLC reading is not observed: no op of this account's is
//!   stamped after it, so it cannot skew one.
//! - A member of a group is held until the rest of its group has arrived,
//!   as in the account's vault (`Engine::fold_received`, ADR-0065 §6), so the
//!   replica shows a group whole or not at all. Completing it re-opens the
//!   held members from the replica's log under [`ShareKeys`]: the writers
//!   the share's reader believes and the keys held for the share, never the
//!   account's devices or Stream keys. The same keys open the replica's log
//!   when it is rebuilt (`Engine::rebuild_if_stale_with`).
//! - An op this build parks (a field-op kind it cannot merge, a schema
//!   fingerprint it disagrees with, a newer schema's `Patch` it cannot read)
//!   is not applied and not logged, so a
//!   later build that reads it applies it when it arrives again. A snapshot
//!   that retains one is not joined, because the floor would rise past it
//!   (`Engine::join_shared_snapshot`).

use super::chain::{check_covered, check_links};
use super::groups::{event_of, Folded};
use super::lww::{remap_legacy_inbox, LwwStamp};
use super::merge::{check_patch, PatchProblem};
use super::oplog::{remote_op_id, upsert_sync_cursor};
use super::park::{newer_schema, schema_fp_mismatch};
use super::snapshot::in_tx;
use super::sync::oplog_to_sqlite;
use super::{Engine, EngineError, LogKeys, ShareKeys};
use crate::events::DomainEvent;
use crate::inner_op::{InnerOp, OpEffect};
use sunrise_crypto::OpEnvelope;
use sunrise_storage::{Db, OpLog};

/// What applying one op in a replica did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReplicaApply {
    /// Logged, and folded where it is an entity op: the events a screen of
    /// the replica would broadcast.
    Applied(Vec<DomainEvent>),
    /// The replica already held it.
    Duplicate,
    /// This build parks it, so it is neither logged nor folded.
    Skipped,
}

impl Engine {
    /// Log `inner`, read from `env` (whose bytes are `envelope_bytes`), in
    /// the shared Stream `replica`, and fold it into its entity there, or
    /// hold it until its group is complete; `keys` open the held members
    /// again then. See the [module docs](self) for what this does not do.
    ///
    /// # Errors
    /// [`EngineError::RemoteOpInvalid`] for a `Patch` that does not read;
    /// [`EngineError::Invalid`] when a held member of the group it completes
    /// does not open under `keys`; storage failures. Either way nothing is
    /// logged.
    pub(crate) fn apply_shared_op(
        &self,
        replica: &mut Db,
        keys: &ShareKeys,
        env: &OpEnvelope,
        envelope_bytes: &[u8],
        mut inner: InnerOp,
        now_ms: u64,
    ) -> Result<ReplicaApply, EngineError> {
        if schema_fp_mismatch(env) {
            return Ok(ReplicaApply::Skipped);
        }
        remap_legacy_inbox(&mut inner);
        if let InnerOp::Patch(p) = &inner {
            match check_patch(p) {
                Ok(_) => {}
                Err(PatchProblem::Park(_)) => return Ok(ReplicaApply::Skipped),
                Err(PatchProblem::Invalid(_)) if newer_schema(env) => {
                    return Ok(ReplicaApply::Skipped)
                }
                Err(PatchProblem::Invalid(why)) => {
                    return Err(EngineError::RemoteOpInvalid(format!("patch: {why}")));
                }
            }
        }
        let lww = LwwStamp {
            hlc: env.hlc,
            device: env.device_id,
            seq: env.seq,
        };
        let op_id = remote_op_id(&env.stream_id, &env.device_id, env.seq);
        let target = inner.target_ref();
        let entity_op = !inner.is_control() && !matches!(inner, InnerOp::StreamDigest(_));
        let applied = in_tx(replica, |tx| -> Result<Option<Vec<Folded>>, EngineError> {
            if check_covered(tx, env, envelope_bytes, now_ms)? {
                return Ok(None);
            }
            OpLog::insert(
                tx,
                &op_id,
                &env.stream_id,
                &env.device_id,
                env.seq,
                env.hlc.physical_ms,
                envelope_bytes,
                inner.inner_kind(),
                inner.target_kind(),
                Some(target.bytes()),
                Some(now_ms),
                Some(&env.device_id),
                now_ms,
                &[],
            )
            .map_err(oplog_to_sqlite)?;
            if tx.changes() == 0 {
                return Ok(None);
            }
            check_links(tx, &op_id, env, envelope_bytes, now_ms)?;
            let folded = if entity_op {
                self.fold_received(
                    tx,
                    LogKeys::Share(keys),
                    &inner,
                    &lww,
                    &env.stream_id,
                    now_ms,
                )?
            } else {
                Vec::new()
            };
            upsert_sync_cursor(tx, &env.stream_id, &env.device_id, now_ms)?;
            Ok(Some(folded))
        })?;
        let Some(folded) = applied else {
            return Ok(ReplicaApply::Duplicate);
        };
        let events = match inner.effect() {
            OpEffect::Create | OpEffect::Update | OpEffect::Delete => {
                folded.iter().map(|&(t, e)| event_of(t, e)).collect()
            }
            OpEffect::Control => Vec::new(),
        };
        Ok(ReplicaApply::Applied(events))
    }
}
