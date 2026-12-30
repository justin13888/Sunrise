//! Catching a share's replica up from the owner's pinned snapshot record
//! (ADR-0074 §6, ADR-0068).
//!
//! A replica the relay answers with `SYNC_CURSOR_GAP` has fallen below what
//! the relay still retains of the owner's Stream. The owner's compactor pins
//! the Stream's snapshot record, and the relay serves it, and the blob it
//! names, to a holder of the Stream's viewer grant. [`Core::apply_shared_snapshot`]
//! applies it in the replica the way `Engine::apply_snapshot_into` applies one in
//! the vault, under the share's own trust roots:
//!
//! 1. The body opens under the key held for the share at the record's epoch
//!    (`Engine::open_shared_snapshot`).
//! 2. Every retained op it carries is read and applied as a delivered
//!    envelope of the share is ([`Core::apply_held_envelope`]): each is
//!    verified on its own, so a writer cert among them is believed before
//!    the record's signature is checked against it.
//! 3. The record's signature verifies under a writer cert the share
//!    believes, its frontier agrees with the replica's chain, and its state
//!    is joined and the replica's floors and cursors rise to it
//!    (`Engine::join_shared_snapshot`).
//!
//! A retained op that waits on a cert or on a key that can still arrive (an
//! epoch above the newest the share holds) holds the join back, as a missing
//! one does in the vault: raising the floors past it would drop it when it
//! is released. One at an epoch from before the share, which can never be
//! read here, does not.
//!
//! One this build cannot read but a newer build may (an unknown kind, a
//! newer schema's payload, a `Patch` it parks) refuses the whole record as a
//! newer build's (ADR-0083 §4). The replica logs no such op, so a floor
//! raised past it would cover it when the updated build is offered it again.
//! The vault has no such case: it logs the op it parks, and
//! `Engine::apply_snapshot_into` joins around the row.

use super::{held_share, load_reader, unreadable, waiting_envelopes, Landed, ShareKey};
use crate::core::{Core, CoreError};
use crate::engine::{Engine, EngineError, SnapshotApplied};
use rusqlite::params;
use sunrise_storage::Db;

impl Core {
    /// Apply `record`, the owner's pinned snapshot of `stream_id`, in the
    /// replica of the share of it from `granter_identity_id` (ADR-0074 §6).
    /// The `shared_replica::snapshot` module docs give the order it is checked in.
    ///
    /// Returns [`SnapshotApplied::NoKey`] where the share holds no key at the
    /// record's epoch, [`SnapshotApplied::Pending`] where a retained op waits
    /// on a cert or a key still to come (apply the record again once it has),
    /// and [`SnapshotApplied::Covered`] where the replica already holds
    /// everything it states.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; [`EngineError::Invalid`] where no
    /// share of the Stream is held from that granter, its reader was not kept,
    /// it has expired or the relay ended its grant, or the record is
    /// malformed, forged, of another Stream or of a history the replica's
    /// disagrees with; [`EngineError::NewerBuild`] where the record, or an op
    /// it retains, is one only a newer build reads, and nothing was joined;
    /// [`EngineError::UnknownDevice`] when the share believes no cert of the
    /// record's writer; storage failures.
    pub fn apply_shared_snapshot(
        &self,
        granter_identity_id: [u8; 16],
        stream_id: [u8; 16],
        record: &[u8],
    ) -> Result<SnapshotApplied, CoreError> {
        self.ensure_open()?;
        let now_ms = self.now_ms();
        let key = (granter_identity_id, stream_id);
        let db = self.db.lock();
        let held = held_share(&db, key)?;
        let (mut reader, revoked) = load_reader(&db, key)?.ok_or_else(unreadable)?;
        if revoked.is_some() || held.expires_at_ms.is_some_and(|at| now_ms >= at) {
            return Err(invalid("the share is no longer read"));
        }
        let mut replicas = self.shared_replicas.lock();
        let replica = self.share_replica(&db, &mut replicas, key)?;
        let keys = self.share_keys(&db, key, Some(&reader))?;
        let Some(snap) = Engine::open_shared_snapshot(record, &keys)? else {
            return Ok(SnapshotApplied::NoKey);
        };
        if snap.stream_id() != stream_id {
            return Err(invalid("the record is of another Stream"));
        }
        let mut left = Landed::default();
        for envelope in &snap.retained {
            match self.apply_held_envelope(&db, replica, key, &mut reader, &held, envelope, now_ms)
            {
                Ok((_, landed)) => left.unread.extend(landed.unread),
                // A retained op is verified on its own; one the share's reader
                // refuses is the owner's to have sent, and leaves the record's
                // own state to stand or fall by its signature, unless a newer
                // schema wrote it.
                Err(e) if super::is_refusal(&e) => {
                    left.note_refused(envelope);
                    tracing::warn!(
                        ev = "core.share.snapshot_op_refused",
                        stream_h = crate::bytes::hex_short(&stream_id),
                        cause = %e,
                        "an op a shared Stream's snapshot carried was refused"
                    );
                }
                Err(e) => return Err(e),
            }
        }
        // What the retained ops taught the reader: a writer cert, an epoch.
        // An op is counted as waiting only on what these still lack, so one
        // whose writer's cert came in the same record is not.
        let keys = self.share_keys(&db, key, Some(&reader))?;
        let waiting = still_coming(&db, replica, key, &keys, &snap.retained)?;
        // An op released from the queue that the record does not retain is in
        // its state, or above its frontier.
        left.unread
            .retain(|envelope| snap.retained.contains(envelope));
        Ok(self.engine.join_shared_snapshot(
            replica,
            &keys,
            &snap,
            record,
            waiting,
            &left.unread,
        )?)
    }

    /// The relay grant the share of `stream_id` from `granter_identity_id` is
    /// read through: the one claimed at its newest epoch, as its `Subscribe`
    /// names it. `None` where no such share is held.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; storage failures.
    pub(crate) fn shared_relay_grant(
        &self,
        granter_identity_id: [u8; 16],
        stream_id: [u8; 16],
    ) -> Result<Option<[u8; 16]>, CoreError> {
        self.ensure_open()?;
        let db = self.db.lock();
        Ok(super::newest_relay_grant(
            &db,
            (granter_identity_id, stream_id),
        )?)
    }
}

/// How many of `retained` the replica neither holds nor covers, and that
/// still wait in the share's queue on something that can arrive: a writer
/// cert `keys` lacks, or a key at an epoch above the newest held.
fn still_coming(
    db: &Db,
    replica: &Db,
    key: ShareKey,
    keys: &crate::engine::ShareKeys,
    retained: &[Vec<u8>],
) -> Result<usize, CoreError> {
    let newest = keys.keys.keys().next_back().copied();
    let waiting: std::collections::HashSet<([u8; 16], i64)> = waiting_envelopes(db, key)?
        .into_iter()
        .map(|(device, seq, _)| (device, seq))
        .collect();
    let mut n = 0;
    for envelope in retained {
        let Ok(env) = sunrise_crypto::decode_envelope(envelope) else {
            continue;
        };
        let seq = i64::try_from(env.seq).unwrap_or(i64::MAX);
        if !waiting.contains(&(env.device_id, seq)) || logged(replica, &env.device_id, seq)? {
            continue;
        }
        let key_to_come =
            !keys.keys.contains_key(&env.epoch) && newest.is_none_or(|e| env.epoch > e);
        if !keys.writers.contains_key(&env.device_id) || key_to_come {
            n += 1;
        }
    }
    Ok(n)
}

/// Whether the replica logged the op of `device` at `seq`.
fn logged(replica: &Db, device: &[u8; 16], seq: i64) -> rusqlite::Result<bool> {
    replica.conn().query_row(
        "SELECT EXISTS (SELECT 1 FROM ops WHERE device_id = ? AND seq = ?)",
        params![&device[..], seq],
        |r| r.get(0),
    )
}

fn invalid(why: &str) -> CoreError {
    CoreError::Engine(EngineError::Invalid(why.into()))
}
