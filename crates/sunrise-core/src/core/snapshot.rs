//! A stream's snapshot record (ADR-0068): reading and applying one, and
//! choosing which this replica publishes to the relay.

use super::{Core, CoreError};
#[cfg(doc)]
use crate::engine::Engine;
use crate::engine::{
    EngineError, ForkJoined, RelayReach, RevisedBy, SnapshotApplied, SnapshotRefusal,
};
use crate::snapshot_sync::Publishable;

/// What reading a snapshot record the relay pins came to, for a device that
/// has to decide whether the pin may be replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PinRead {
    /// This vault now holds everything the record states: it was applied.
    Applied,
    /// This vault already held everything the record states.
    Held,
    /// It is of another history than this vault's, and its state was joined
    /// ([`Engine::join_fork`]).
    Joined(ForkJoined),
    /// It is refused, for a reason that can never become untrue here
    /// ([`SnapshotRefusal::revised_by`]).
    Refused(SnapshotRefusal),
    /// It is refused, for a reason an op of the vault-meta stream can make
    /// untrue: a revocation is withdrawn or unwound, a cert or an identity
    /// arrives. It stands only for as long as this vault learns no more of that
    /// stream.
    Doubted {
        /// The refusal.
        kind: SnapshotRefusal,
        /// Whether it is a record of the vault-meta stream itself, and this
        /// vault holds every op it carries: what could overturn the refusal is
        /// then not in it.
        read: bool,
    },
    /// It may be read later, for the reason named: a key, a cert, a newer
    /// build or the time has to come first.
    NotYet(&'static str),
}

impl Core {
    /// The latest snapshot record of `stream_id` this vault wrote or applied,
    /// verbatim: what a new device bootstraps that stream from.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; storage failures.
    pub fn stream_snapshot(&self, stream_id: [u8; 16]) -> Result<Option<Vec<u8>>, CoreError> {
        self.ensure_open()?;
        let db = self.db.lock();
        Ok(self.engine.stream_snapshot(&db, &stream_id)?)
    }

    /// Apply a snapshot record another device wrote, and broadcast what it
    /// changed on `changes()`. See [`Engine::apply_snapshot_into`] for the checks
    /// and for what each outcome means. `reach` is what the relay answered after
    /// the record was fetched.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; [`EngineError::SnapshotRefused`] for
    /// a record that is malformed, forged or of another history; storage
    /// failures.
    pub(crate) fn apply_record(
        &self,
        record: &[u8],
        reach: &RelayReach,
    ) -> Result<SnapshotApplied, CoreError> {
        self.ensure_open()?;
        let mut events = Vec::new();
        let outcome = {
            let mut db = self.db.lock();
            self.engine
                .apply_snapshot_into(&mut db, record, reach, &mut events)
        };
        // A refused record can have carried ops that were applied.
        for ev in events {
            let _ = self.changes_tx.send(ev);
        }
        Ok(outcome?)
    }

    /// Join a record that is of another history than this vault's
    /// ([`Engine::join_fork`]), and broadcast what it changed.
    ///
    /// # Errors
    /// Those of [`Engine::join_fork`].
    pub(crate) fn join_other_history(
        &self,
        record: &[u8],
        reach: &RelayReach,
    ) -> Result<ForkJoined, CoreError> {
        let mut events = Vec::new();
        let joined = self
            .engine
            .join_fork(&mut self.db.lock(), record, reach, &mut events);
        for ev in events {
            let _ = self.changes_tx.send(ev);
        }
        Ok(joined?)
    }

    /// [`Engine::states_beyond`].
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn states_beyond(
        &self,
        record: &[u8],
        reach: Option<&RelayReach>,
    ) -> Result<bool, CoreError> {
        let mut db = self.db.lock();
        Ok(self.engine.states_beyond(&mut db, record, reach)?)
    }

    /// The snapshot records this replica should publish now (ADR-0068): each
    /// stream's latest record held here that this replica wrote, while it is
    /// that stream's compactor, unless this process already saw the relay pin
    /// it, or it covers an op the relay has not acknowledged yet
    /// ([`Engine::covers_unsent`]): a later tick publishes that one. So does one
    /// for a stream whose pin failed a short while ago
    /// ([`Core::note_pin_failed`]).
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; storage failures.
    pub(crate) fn snapshots_to_publish(&self) -> Result<Vec<Publishable>, CoreError> {
        self.ensure_open()?;
        let policy = *self.compaction_policy.lock();
        let mut db = self.db.lock();
        let own = self.engine.own_stream_snapshots(&db)?;
        let published = self.published_snapshots.lock().clone();
        let mut out = Vec::new();
        for (stream, record) in own {
            let blob_id = crate::snapshot_sync::blob_id_of(&record);
            if published.get(&stream) == Some(&blob_id) || self.pin_waits(&db, &stream)? {
                continue;
            }
            if self.engine.is_stream_compactor(&mut db, &stream, &policy)?
                && !self.engine.covers_unsent(&db, &stream, &record)?
            {
                out.push(Publishable {
                    stream,
                    blob_id,
                    record,
                });
            }
        }
        Ok(out)
    }

    /// Read `record`, which the relay pins: apply it through
    /// [`Core::apply_record`]'s checks, and say what that leaves of
    /// the pin. Every way a record can be refused is named here, so that a new
    /// one has to be placed on one side or the other.
    ///
    /// # Errors
    /// A failure of this vault's own, such as storage, which says nothing about
    /// the record.
    pub(crate) fn read_pinned_snapshot(
        &self,
        record: &[u8],
        reach: &RelayReach,
    ) -> Result<PinRead, CoreError> {
        let read = match self.apply_record(record, reach) {
            Err(CoreError::Engine(EngineError::SnapshotRefused {
                kind: SnapshotRefusal::OtherHistory,
                ..
            })) => match self.join_other_history(record, reach) {
                Ok(fork) if fork.missing == 0 => return Ok(PinRead::Joined(fork)),
                Ok(fork) => Ok(SnapshotApplied::Pending {
                    missing: fork.missing,
                }),
                Err(e) => Err(e),
            },
            read => read,
        };
        let e = match read {
            Ok(SnapshotApplied::Applied { .. }) => return Ok(PinRead::Applied),
            Ok(SnapshotApplied::Covered) => return Ok(PinRead::Held),
            Ok(SnapshotApplied::NoKey) => return Ok(PinRead::NotYet("no_key")),
            Ok(SnapshotApplied::Pending { .. }) => return Ok(PinRead::NotYet("pending")),
            Err(CoreError::Engine(e)) => e,
            Err(e) => return Err(e),
        };
        match e {
            EngineError::NewerBuild(_) => Ok(PinRead::NotYet("newer_build")),
            EngineError::UnknownDevice => Ok(PinRead::NotYet("unknown_device")),
            EngineError::SnapshotRefused { kind, .. } => Ok(match kind.revised_by() {
                RevisedBy::Nothing => PinRead::Refused(kind),
                RevisedBy::VaultMeta => PinRead::Doubted {
                    kind,
                    read: self.engine.meta_record_read(&self.db.lock(), record)?,
                },
                RevisedBy::Key | RevisedBy::Time => PinRead::NotYet(kind.reason()),
            }),
            EngineError::Storage(_)
            | EngineError::Sqlite(_)
            | EngineError::Validation(_)
            | EngineError::OpLog(_)
            | EngineError::Cbor(_)
            | EngineError::InnerOp(_)
            | EngineError::NotFound(_)
            | EngineError::Invalid(_)
            | EngineError::RemoteOpInvalid(_)
            | EngineError::RemoteOpWrongKey
            | EngineError::Keychain(_)
            | EngineError::ReservedStream
            | EngineError::FeatureMissing { .. }
            | EngineError::FeatureUnsupportedByDevices { .. } => Err(CoreError::Engine(e)),
        }
    }

    /// Whether `envelope`, which the receive path refused with `e`, may apply
    /// when the relay sends it again ([`Engine::may_apply_later`]). Where this
    /// vault cannot say, it may.
    pub(crate) fn may_apply_later(&self, envelope: &[u8], e: &CoreError) -> bool {
        // Anything else is this vault's own failure, and not the op's.
        let CoreError::Engine(e) = e else {
            return true;
        };
        let db = self.db.lock();
        self.engine
            .may_apply_later(&db, envelope, e)
            .unwrap_or(true)
    }
}

#[cfg(test)]
impl Core {
    /// [`Self::apply_record`], from a relay that cannot say how far it reaches.
    pub(crate) fn apply_stream_snapshot(
        &self,
        record: &[u8],
    ) -> Result<SnapshotApplied, CoreError> {
        self.apply_record(record, &RelayReach::NoRoute)
    }

    /// [`Self::read_pinned_snapshot`], from a relay as in
    /// [`Self::apply_stream_snapshot`].
    pub(crate) fn read_pin_unasked(&self, record: &[u8]) -> Result<PinRead, CoreError> {
        self.read_pinned_snapshot(record, &RelayReach::NoRoute)
    }

    /// [`Self::join_other_history`], from a relay as in
    /// [`Self::apply_stream_snapshot`].
    pub(crate) fn join_fork(&self, record: &[u8]) -> Result<ForkJoined, CoreError> {
        self.join_other_history(record, &RelayReach::NoRoute)
    }

    /// [`Engine::resealed_snapshot`] of this vault's engine.
    pub(crate) fn resealed_snapshot(
        &self,
        record: &[u8],
        change: impl FnOnce(&mut Vec<(ciborium::value::Value, ciborium::value::Value)>),
    ) -> Vec<u8> {
        self.engine.resealed_snapshot(record, change)
    }

    /// `record`, one this vault wrote, retaining `envelope` as well.
    pub(crate) fn retaining_snapshot(&self, record: &[u8], envelope: Vec<u8>) -> Vec<u8> {
        self.engine
            .resealed_body(record, |_, retained| retained.push(envelope))
    }

    /// [`Engine::reclaimed_snapshot`] of this vault's engine.
    pub(crate) fn reclaimed_snapshot(
        &self,
        record: &[u8],
        epoch: u32,
        claim: impl Fn(&[u8; 16], &mut u64, &mut [u8; 32]),
    ) -> Vec<u8> {
        self.engine.reclaimed_snapshot(record, epoch, claim)
    }

    /// The ops of `kind` this vault wrote and still holds, oldest first.
    pub(crate) fn own_ops(&self, kind: &str) -> Vec<Vec<u8>> {
        let db = self.db.lock();
        let sql = "SELECT envelope FROM ops WHERE device_id = ?1 AND inner_kind = ?2
                   ORDER BY stream_id, seq";
        let mut ops = db.conn().prepare(sql).unwrap();
        let me = self.device_id();
        let rows = ops.query_map(rusqlite::params![&me[..], kind], |r| r.get(0));
        rows.unwrap().map(Result::unwrap).collect()
    }

    /// The ops of `stream` this vault wrote and still holds, oldest first.
    pub(crate) fn own_stream_ops(&self, stream: [u8; 16]) -> Vec<Vec<u8>> {
        let db = self.db.lock();
        let sql = "SELECT envelope FROM ops WHERE device_id = ?1 AND stream_id = ?2 ORDER BY seq";
        let mut ops = db.conn().prepare(sql).unwrap();
        let me = self.device_id();
        let rows = ops.query_map(rusqlite::params![&me[..], &stream[..]], |r| r.get(0));
        rows.unwrap().map(Result::unwrap).collect()
    }

    /// A record of `stream` as this vault stands, or `None` where it cannot
    /// publish one.
    pub(crate) fn rewrite_snapshot(
        &self,
        stream: [u8; 16],
    ) -> Result<Option<Publishable>, CoreError> {
        Ok(self.seal_snapshot(stream)?.ok())
    }

    /// Send this device's certificate again, which asks for the keys it lacks.
    pub(crate) fn republish_cert(&self) {
        let mut db = self.db.lock();
        self.engine.publish_device_cert_again(&mut db);
    }

    /// Forget what `holder` was sent, so that it is sent it again.
    pub(crate) fn forget_sent_to(&self, holder: &[u8; 16]) {
        let sql = "DELETE FROM stream_key_holders WHERE holder_device_id = ?1";
        let db = self.db.lock();
        db.conn().execute(sql, [&holder[..]]).unwrap();
    }

    /// How many of this vault's rows say it sealed `key` to `holder` itself.
    pub(crate) fn sealed_to(&self, key: &[u8; 32], holder: &[u8; 16]) -> i64 {
        let id = sunrise_crypto::stream_key_id(&sunrise_crypto::StreamKey::from_bytes(*key));
        let sql = "SELECT count(*) FROM stream_key_holders
                   WHERE holder_device_id = ?1 AND named_by = ?2 AND key_id = ?3";
        let by = self.device_id();
        let db = self.db.lock();
        let row = db
            .conn()
            .query_row(sql, [&holder[..], &by[..], &id[..]], |r| r.get(0));
        row.unwrap()
    }

    /// Whether a member said that `key` comes after a revocation this device lacks.
    pub(crate) fn is_early(&self, key: &[u8; 32]) -> bool {
        let id = sunrise_crypto::stream_key_id(&sunrise_crypto::StreamKey::from_bytes(*key));
        let sql = "SELECT stream_id, epoch FROM stream_keys WHERE key_id = ?1";
        let mut db = self.db.lock();
        db.with_tx(|tx| {
            let (stream, epoch): (Vec<u8>, u32) =
                tx.query_row(sql, [&id[..]], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let stream = crate::bytes::to16(&stream).unwrap();
            crate::keychain::Keychain::is_early_tx(tx, &stream, epoch, id)
        })
        .unwrap()
    }

    /// The key this device writes to `stream` under, where it has one.
    pub(crate) fn live_key(&self, stream: [u8; 16]) -> Option<(u32, [u8; 32])> {
        let mut db = self.db.lock();
        let live = db.with_tx(|tx| self.engine.keychain().current_stream_key_tx(tx, &stream));
        live.unwrap().map(|(epoch, key)| (epoch, *key.as_bytes()))
    }

    /// Put this vault back to what a build before migration 0069 left, with the last
    /// certificate of `sender` parked as an op of a kind it did not know.
    pub(crate) fn as_before_key_statements(&self, sender: &[u8; 16]) {
        let db = self.db.lock();
        db.conn()
            .execute_batch(
                "DELETE FROM stream_key_revocations;
                 DELETE FROM stream_key_identities;
                 DELETE FROM stream_key_statements_read;",
            )
            .unwrap();
        let parked = db.conn().execute(
            "INSERT INTO parked_ops
                 (op_id, reason, kind, hlc_logical, parked_under_doc_schema_v, parked_at_ms)
             SELECT op_id, 'unknown_kind', inner_kind, 0, 40, 0 FROM ops
             WHERE device_id = ?1 AND inner_kind = 'device.cert'
             ORDER BY seq DESC LIMIT 1",
            [&sender[..]],
        );
        assert_eq!(parked.unwrap(), 1);
    }

    /// Write a digest of `stream`, due or not.
    pub(crate) fn publish_digest(&self, stream: [u8; 16]) {
        let mut db = self.db.lock();
        assert!(self.engine.publish_stream_digest(&mut db, &stream).unwrap());
    }

    /// Whether this device is `stream`'s compactor now.
    pub(crate) fn compacts(&self, stream: [u8; 16]) -> bool {
        let policy = *self.compaction_policy.lock();
        self.engine
            .is_stream_compactor(&mut self.db.lock(), &stream, &policy)
            .unwrap()
    }

    /// The live sync state [`Core::query`] answers `SyncStatus` from.
    pub(crate) fn sync_shared(&self) -> &crate::sync_driver::SyncShared {
        &self.sync_shared
    }
}
