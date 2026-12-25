//! A stream's snapshot record (ADR-0068): reading and applying one, and
//! choosing which this replica publishes to the relay.

use super::{Core, CoreError};
#[cfg(doc)]
use crate::engine::Engine;
use crate::engine::{EngineError, SnapshotApplied, SnapshotRefusal, META_STREAM};
use crate::snapshot_sync::Publishable;

/// What reading a snapshot record the relay pins came to, for a device that
/// has to decide whether the pin may be replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PinRead {
    /// This vault now holds everything the record states: it was applied.
    Applied,
    /// This vault already held everything the record states.
    Held,
    /// No device can ever learn anything from it: it counts for nothing.
    Refused(SnapshotRefusal),
    /// It fails a check a vault behind on the vault-meta stream cannot make
    /// yet. For good only where this one is not behind.
    Unverified,
    /// It may be read later, for the reason named: a key, a cert, a newer
    /// build or the time has to come first.
    NotYet(&'static str),
}

/// What decides whether a pin that could not be read may be readable now. Any
/// change is a reason to read it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PinReadiness {
    keys: i64,
    certs: i64,
    revocations: i64,
    identities: i64,
    /// Ops still waiting for a key or a cert.
    waiting: i64,
    /// The hour, so that a pin waiting for the clock, or for something not
    /// counted above, is read once an hour.
    hour: u64,
    /// Whether this vault holds everything the relay has of the vault-meta
    /// stream, which carries every cert, key envelope and revocation.
    pub(crate) meta_current: bool,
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
    /// changed on `changes()`. See [`Engine::apply_snapshot`] for the checks
    /// and for what each outcome means.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; [`EngineError::SnapshotRefused`] for
    /// a record that is malformed, forged or of another history; storage
    /// failures.
    pub fn apply_stream_snapshot(
        &self,
        record: &[u8],
    ) -> Result<crate::engine::SnapshotApplied, CoreError> {
        self.ensure_open()?;
        let (outcome, events) = {
            let mut db = self.db.lock();
            self.engine.apply_snapshot(&mut db, record)?
        };
        for ev in events {
            let _ = self.changes_tx.send(ev);
        }
        Ok(outcome)
    }

    /// The snapshot records this replica should publish now (ADR-0068): each
    /// stream's latest record held here that this replica wrote, while it is
    /// that stream's compactor, unless this process already saw the relay pin
    /// it, or it covers an op the relay has not acknowledged yet
    /// ([`Engine::covers_unsent`]): a later tick publishes that one.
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
            if published.get(&stream) == Some(&blob_id) {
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
    /// [`Core::apply_stream_snapshot`]'s checks, and say what that leaves of
    /// the pin. Every way a record can be refused is named here, so that a new
    /// one has to be placed on one side or the other.
    ///
    /// # Errors
    /// A failure of this vault's own, such as storage, which says nothing about
    /// the record.
    pub(crate) fn read_pinned_snapshot(&self, record: &[u8]) -> Result<PinRead, CoreError> {
        let e = match self.apply_stream_snapshot(record) {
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
            EngineError::SnapshotRefused { kind, .. } => Ok(match kind {
                SnapshotRefusal::Malformed
                | SnapshotRefusal::Forged
                | SnapshotRefusal::RevokedWriter
                | SnapshotRefusal::OtherHistory => PinRead::Refused(kind),
                SnapshotRefusal::Unverified => PinRead::Unverified,
                SnapshotRefusal::WrongKey => PinRead::NotYet("no_key"),
                SnapshotRefusal::ClockAhead => PinRead::NotYet("clock_ahead"),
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
            | EngineError::Keychain(_)
            | EngineError::ReservedStream
            | EngineError::FeatureMissing { .. }
            | EngineError::FeatureUnsupportedByDevices { .. } => Err(CoreError::Engine(e)),
        }
    }

    /// What a pin that could not be read waits on ([`PinReadiness`]).
    /// `meta_replayed` is whether the relay has replayed the whole vault-meta
    /// stream to this session.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn pin_readiness(&self, meta_replayed: bool) -> Result<PinReadiness, CoreError> {
        let db = self.db.lock();
        let count = |table: &str| {
            db.conn()
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        };
        let meta_waiting: i64 = db.conn().query_row(
            "SELECT COUNT(*) FROM deferred_ops WHERE stream_id = ?1",
            [&META_STREAM[..]],
            |r| r.get(0),
        )?;
        Ok(PinReadiness {
            keys: count("stream_keys")?,
            certs: count("devices")?,
            revocations: count("device_revocations")?,
            identities: count("identity_transitions")?,
            waiting: count("deferred_ops")?,
            hour: self.now_ms() / 3_600_000,
            meta_current: meta_replayed && meta_waiting == 0,
        })
    }

    /// Write `stream`'s record again, at everything this vault holds now, for
    /// a device that has just read the pinned one. It covers that one, and
    /// what this device holds beside it. `None` where no record states this
    /// vault ([`Engine::write_stream_snapshot`]).
    ///
    /// Whether this device is the stream's compactor is the caller's to ask.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn rewrite_snapshot(
        &self,
        stream: [u8; 16],
    ) -> Result<Option<Publishable>, CoreError> {
        let mut db = self.db.lock();
        let record = self.engine.write_stream_snapshot(&mut db, &stream)?;
        Ok(record.map(|record| Publishable {
            stream,
            blob_id: crate::snapshot_sync::blob_id_of(&record),
            record,
        }))
    }

    /// Whether `own` covers an op the relay has not acknowledged
    /// ([`Engine::covers_unsent`]).
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn covers_unsent(&self, own: &Publishable) -> Result<bool, CoreError> {
        let db = self.db.lock();
        Ok(self.engine.covers_unsent(&db, &own.stream, &own.record)?)
    }

    /// Remember that the relay pins `blob_id` as `stream`'s snapshot record.
    pub(crate) fn note_snapshot_published(&self, stream: [u8; 16], blob_id: [u8; 16]) {
        self.published_snapshots.lock().insert(stream, blob_id);
    }
}

/// The name `stream` has in this vault: the account's own Stream's, or the one
/// a held share gives it. `None` where the vault holds neither.
pub(super) fn stream_name(
    db: &sunrise_storage::Db,
    stream: &crate::events::StreamNeedsUpdate,
) -> Result<Option<String>, rusqlite::Error> {
    use rusqlite::OptionalExtension;
    match stream.granter_identity_id {
        None => db
            .conn()
            .query_row(
                "SELECT name FROM streams WHERE stream_id = ?1",
                [&stream.stream_id[..]],
                |r| r.get(0),
            )
            .optional(),
        Some(granter) => db
            .conn()
            .query_row(
                "SELECT name FROM held_share_keys
                 WHERE granter_identity_id = ?1 AND stream_id = ?2
                 ORDER BY epoch DESC LIMIT 1",
                [&granter[..], &stream.stream_id[..]],
                |r| r.get(0),
            )
            .optional(),
    }
}

#[cfg(test)]
impl Core {
    /// [`Engine::resealed_snapshot`] of this vault's engine.
    pub(crate) fn resealed_snapshot(
        &self,
        record: &[u8],
        change: impl FnOnce(&mut Vec<(ciborium::value::Value, ciborium::value::Value)>),
    ) -> Vec<u8> {
        self.engine.resealed_snapshot(record, change)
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

    /// The live sync state [`Core::query`] answers `SyncStatus` from.
    pub(crate) fn sync_shared(&self) -> &crate::sync_driver::SyncShared {
        &self.sync_shared
    }
}
