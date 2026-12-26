//! A stream's snapshot record (ADR-0068): reading and applying one, and
//! choosing which this replica publishes to the relay.

use std::collections::HashMap;

use super::{Core, CoreError};
use crate::engine::Engine;
use crate::engine::{
    reaches, snapshot_reach, EngineError, Reach, RevisedBy, SnapshotApplied, SnapshotRefusal,
    META_STREAM,
};
use crate::snapshot_sync::{Publishable, Withheld};

/// What reading a snapshot record the relay pins came to, for a device that
/// has to decide whether the pin may be replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PinRead {
    /// This vault now holds everything the record states: it was applied.
    Applied,
    /// This vault already held everything the record states.
    Held,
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

/// What this process has asked the relay about pins another device should have
/// kept complete (ADR-0084). Memory only: after a restart the first look asks
/// again.
#[derive(Debug, Default)]
pub(super) struct PinLooks {
    /// When each stream was last looked at.
    at_ms: HashMap<[u8; 16], u64>,
    /// How far the last pin read of each stream reaches, by its blob id.
    reach: HashMap<[u8; 16], ([u8; 16], Reach)>,
}

/// How much of the vault-meta stream, which carries every cert, identity, key
/// envelope and revocation, this vault has read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MetaRead {
    /// The relay is still replaying it.
    Behind,
    /// The relay has replayed it, and an op of it is not read: it waits here,
    /// or was refused for something that may still come. No replay brings that
    /// by itself, so one op that can never be read keeps this for good.
    Unread,
    /// All the relay can replay of it, and the relay lacks some of what this
    /// vault never received. Only a pinned record can bring that.
    Gapped,
    /// All of it.
    Whole,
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
    /// How much of the vault-meta stream this vault has read.
    pub(crate) meta: MetaRead,
}

impl PinReadiness {
    /// Whether something a pin may wait for has changed since `before`, the
    /// passing of the hour aside.
    pub(crate) fn has_moved_since(self, before: Self) -> bool {
        self != Self {
            hour: self.hour,
            ..before
        }
    }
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
        let mut events = Vec::new();
        let outcome = {
            let mut db = self.db.lock();
            self.engine
                .apply_snapshot_into(&mut db, record, &mut events)
        };
        // A refused record can have carried ops that were applied.
        for ev in events {
            let _ = self.changes_tx.send(ev);
        }
        Ok(outcome?)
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

    /// What a pin that could not be read waits on ([`PinReadiness`]).
    /// `meta` is how much of the vault-meta stream the session has read; an op
    /// of it that waits here for a key, or for a newer build, makes that less.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn pin_readiness(&self, meta: MetaRead) -> Result<PinReadiness, CoreError> {
        let db = self.db.lock();
        let count = |table: &str| {
            db.conn()
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        };
        let meta_waiting: i64 = db.conn().query_row(
            "SELECT (SELECT COUNT(*) FROM deferred_ops WHERE stream_id = ?1)
                  + (SELECT COUNT(*) FROM parked_ops p JOIN ops o ON o.op_id = p.op_id
                     WHERE o.stream_id = ?1)",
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
            meta: if meta_waiting == 0 || meta == MetaRead::Behind {
                meta
            } else {
                MetaRead::Unread
            },
        })
    }

    /// The streams whose pinned record this device should look at now, because
    /// it may lack ops this vault has held for long and the compactor has not
    /// acknowledged ([`Engine::pin_may_lack_ops`], ADR-0084). A stream is
    /// looked at once per [`crate::engine::CompactionPolicy::repair_every_ms`],
    /// and again sooner where `withheld` says that a pin was kept for something
    /// that has come since.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; storage failures.
    pub(crate) fn pins_to_look_at(
        &self,
        meta: MetaRead,
        withheld: &Withheld,
    ) -> Result<Vec<[u8; 16]>, CoreError> {
        self.ensure_open()?;
        let policy = *self.compaction_policy.lock();
        let now_ms = self.now_ms();
        let readiness = self.pin_readiness(meta)?;
        let mut db = self.db.lock();
        let mut out = Vec::new();
        for stream in Engine::held_streams(&db)? {
            let looked = self.pin_looks.lock().at_ms.get(&stream).copied();
            let waited = looked.is_none_or(|t| now_ms.saturating_sub(t) >= policy.repair_every_ms);
            if !waited && !withheld.get(&stream).is_some_and(|h| h.is_due(readiness)) {
                continue;
            }
            if self.engine.pin_may_lack_ops(&mut db, &stream, &policy)? {
                out.push(stream);
            } else {
                self.note_pin_looked_at(stream);
            }
        }
        Ok(out)
    }

    /// Remember that `stream`'s pinned record needs no look for a while.
    pub(crate) fn note_pin_looked_at(&self, stream: [u8; 16]) {
        self.pin_looks.lock().at_ms.insert(stream, self.now_ms());
    }

    /// Whether the pinned record of `stream` reaches every op this vault has
    /// held for [`crate::engine::CompactionPolicy::repair_after_ms`]. `None`
    /// where this vault has not read how far `blob_id` reaches, and
    /// [`Self::note_pin_reach`] has to say first.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn pin_is_complete(
        &self,
        stream: [u8; 16],
        blob_id: [u8; 16],
    ) -> Result<Option<bool>, CoreError> {
        let policy = *self.compaction_policy.lock();
        let db = self.db.lock();
        let read = self.pin_looks.lock().reach.get(&stream).cloned();
        let reach = if let Some((_, reach)) = read.filter(|(id, _)| *id == blob_id) {
            reach
        } else {
            // The one this vault wrote or applied itself.
            let held = self.engine.stream_snapshot(&db, &stream)?;
            match held.filter(|r| crate::snapshot_sync::blob_id_of(r) == blob_id) {
                Some(record) => snapshot_reach(&record, &stream).unwrap_or_default(),
                None => return Ok(None),
            }
        };
        let held = self.engine.long_held(&db, &stream, &policy, true)?;
        Ok(Some(reaches(&reach, &held)))
    }

    /// Remember how far `record`, which the relay pins for `stream` as
    /// `blob_id`, says it reaches: nowhere, where this build cannot read it.
    pub(crate) fn note_pin_reach(&self, stream: [u8; 16], blob_id: [u8; 16], record: &[u8]) {
        let reach = snapshot_reach(record, &stream).unwrap_or_default();
        self.pin_looks.lock().reach.insert(stream, (blob_id, reach));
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

    /// The live sync state [`Core::query`] answers `SyncStatus` from.
    pub(crate) fn sync_shared(&self) -> &crate::sync_driver::SyncShared {
        &self.sync_shared
    }
}
