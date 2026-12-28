//! What this device knows of the snapshot records the relay pins, and what it
//! would put in their place (ADR-0068, ADR-0084).

use std::collections::{BTreeSet, HashMap};

use super::{Core, CoreError};
use crate::engine::{
    Engine, EngineError, ForkJoined, PinClaim, PinMayLack, PinMemory, META_STREAM,
};
use crate::snapshot_sync::{blob_id_of, Publishable, Withheld};

/// What this process has read of the pins another device should have kept
/// complete (ADR-0084). What has to outlive it is in [`PinMemory`].
#[derive(Debug, Default)]
pub(super) struct PinLooks {
    /// When this vault alone last said that a stream's pin needs no look.
    checked_ms: HashMap<[u8; 16], u64>,
    /// What the last pin read of each stream claims, by its blob id.
    claims: HashMap<[u8; 16], ([u8; 16], PinClaim)>,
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

/// Why no record can be written to publish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NoSeal {
    /// It would cover an op of this device's that the relay has not acknowledged
    /// ([`Engine::covers_unsent`]).
    Unsent,
    /// No record states this vault: it holds an op above a gap, or no key.
    Unstated,
}

/// How long a pin that failed once is left alone. Each failure after it doubles
/// that, up to [`crate::engine::CompactionPolicy::repair_every_ms`].
const FIRST_RETRY_MS: u64 = 5 * 60_000;

/// How long a look that ended in a doubt counts for, where a second look has
/// not followed in the session: the next session starts both over.
const DOUBT_MS: u64 = 60 * 60_000;

/// How many records this device pins to repair one stream with a fork in it. A
/// build that cannot join the other side replaces each, and one of the two has
/// to stop.
const MAX_ADDS: u32 = 8;

/// Whether `at_ms` is still to come. One further off than `most_ms` was set by a
/// clock that has since been put back, and counts as past.
const fn is_ahead(at_ms: u64, now_ms: u64, most_ms: u64) -> bool {
    at_ms > now_ms && at_ms - now_ms <= most_ms
}

impl Core {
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
    /// less often where only a digest is not acknowledged ([`PinMayLack::is_due`]),
    /// and again sooner where `withheld` says that a pin was kept for something
    /// that has come since. One whose pin could not be read or replaced waits
    /// first ([`Self::note_pin_failed`]).
    ///
    /// Everything here is asked of this vault alone, so a stream this device
    /// could publish nothing of costs neither a record nor a request: one it
    /// holds an op of above a gap, or has written to since the relay last
    /// acknowledged it.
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
        let mut looks = self.pin_looks.lock();
        let mut out = Vec::new();
        for stream in Engine::held_streams(&db)? {
            let memory = PinMemory::of(&db, &stream)?;
            let ahead = |at_ms| is_ahead(at_ms, now_ms, policy.repair_every_ms);
            if ahead(memory.retry_at_ms) {
                continue;
            }
            let checked = looks.checked_ms.get(&stream);
            let waits = ahead(memory.next_look_ms)
                || checked.is_some_and(|t| now_ms.abs_diff(*t) < policy.repair_every_ms);
            let again = withheld.get(&stream).is_some_and(|h| h.is_due(readiness));
            if waits && !again {
                continue;
            }
            let looked_ms = memory.next_look_ms.saturating_sub(policy.repair_every_ms);
            let lacks = self.engine.pin_may_lack_ops(&mut db, &stream, &policy)?;
            let due =
                lacks.is_due(&policy, looked_ms, now_ms) || (again && lacks != PinMayLack::Nothing);
            if !due || !Engine::can_write_snapshot(&db, &stream)? {
                looks.checked_ms.insert(stream, now_ms);
            } else if !self.engine.has_unsent(&db, &stream)? {
                out.push(stream);
            }
        }
        Ok(out)
    }

    /// Whether the last failure at `stream`'s pin is still being waited out.
    pub(super) fn pin_waits(
        &self,
        db: &sunrise_storage::Db,
        stream: &[u8; 16],
    ) -> Result<bool, CoreError> {
        let most_ms = self.compaction_policy.lock().repair_every_ms;
        let at_ms = PinMemory::of(db, stream)?.retry_at_ms;
        Ok(is_ahead(at_ms, self.now_ms(), most_ms))
    }

    fn remember_pin(&self, stream: &[u8; 16], change: impl FnOnce(&mut PinMemory)) {
        if let Err(e) = PinMemory::change(&self.db.lock(), stream, change) {
            tracing::warn!(
                ev = "sync.snapshot.memory_failed",
                stream_h = crate::bytes::hex_short(stream),
                cause = %e,
                "what came of this stream's pin was not kept"
            );
        }
    }

    /// Remember that `stream`'s pinned record needs no look for a while, less of
    /// one where `doubted` says that a second look is owed.
    pub(crate) fn note_pin_looked_at(&self, stream: [u8; 16], doubted: bool) {
        let every_ms = self.compaction_policy.lock().repair_every_ms;
        let wait_ms = if doubted {
            every_ms.min(DOUBT_MS)
        } else {
            every_ms
        };
        let at_ms = self.now_ms().saturating_add(wait_ms);
        self.remember_pin(&stream, |it| {
            it.next_look_ms = at_ms;
            (it.failures, it.retry_at_ms) = (0, 0);
        });
    }

    /// Remember that `stream`'s pin was reached, so that the next failure counts
    /// as the first.
    pub(crate) fn note_pin_reached(&self, stream: [u8; 16]) {
        self.remember_pin(&stream, |it| (it.failures, it.retry_at_ms) = (0, 0));
    }

    /// Remember that `stream`'s pin could not be read or replaced. Nothing is
    /// tried again before a wait that doubles with each failure in a row, up to
    /// [`crate::engine::CompactionPolicy::repair_every_ms`], and that a restart
    /// does not cut short.
    pub(crate) fn note_pin_failed(&self, stream: [u8; 16]) {
        let most_ms = self.compaction_policy.lock().repair_every_ms;
        let now_ms = self.now_ms();
        self.remember_pin(&stream, |it| {
            let doubled = 1_u64.checked_shl(it.failures.min(32)).unwrap_or(u64::MAX);
            let wait_ms = FIRST_RETRY_MS.saturating_mul(doubled).min(most_ms);
            it.failures = it.failures.saturating_add(1);
            it.retry_at_ms = now_ms.saturating_add(wait_ms);
        });
    }

    /// Remember that a pinned record of `stream` has another chain of `forks`
    /// than this vault.
    pub(crate) fn note_pin_forked(&self, stream: [u8; 16], forks: &BTreeSet<[u8; 16]>) {
        self.remember_pin(&stream, |it| it.forked.extend(forks));
    }

    /// Remember that this device pinned a record of `stream`, with its side of
    /// `forks` and of every other fork it knows of, those it learned of from a
    /// record it read earlier too. `repairs` is whether it did
    /// so for a pin that is not its own to keep.
    pub(crate) fn note_fork_added(
        &self,
        stream: [u8; 16],
        forks: &BTreeSet<[u8; 16]>,
        repairs: bool,
    ) {
        let known = Engine::known_forks(&self.db.lock(), &stream).unwrap_or_default();
        self.remember_pin(&stream, |it| {
            it.forked.extend(forks.union(&known));
            // The record has this vault's side of every fork there is, one a
            // join told of included (#1588).
            it.added.extend(it.forked.iter());
            it.adds += u32::from(repairs && !it.forked.is_empty());
        });
    }

    /// What the record pinned for `stream` as `blob_id` claims, where this vault
    /// has read it: in this process, or because it wrote or applied that one.
    pub(super) fn claim_of(
        &self,
        db: &mut sunrise_storage::Db,
        stream: [u8; 16],
        blob_id: [u8; 16],
    ) -> Result<Option<PinClaim>, CoreError> {
        let read = self.pin_looks.lock().claims.get(&stream).cloned();
        if let Some((_, claim)) = read.filter(|(id, _)| *id == blob_id) {
            return Ok(Some(claim));
        }
        let held = self.engine.stream_snapshot(db, &stream)?;
        match held.filter(|r| blob_id_of(r) == blob_id) {
            Some(record) => Ok(Some(self.engine.pin_claim(db, &stream, &record)?)),
            None => Ok(None),
        }
    }

    /// Whether the pinned record of `stream` is one a device of this account
    /// applies, and brings it every op this vault has held for
    /// [`crate::engine::CompactionPolicy::repair_after_ms`]. `None` where this
    /// vault has not read what `blob_id` claims, and [`Self::note_pin_claim`]
    /// has to say first.
    ///
    /// Its writer is judged each time, since a revocation can come after the
    /// pin. A record of another history is complete once this device has added
    /// its own side to one: the devices that hold the other side keep pinning
    /// theirs, and each would otherwise answer the other for good. So is one
    /// that states no other history, where this vault knows of a fork by other
    /// means ([`Engine::known_forks`]). A later pin can have lost that side
    /// again, by a build that replaces what it does not read, so it is added
    /// again where an entity of it is missing, [`MAX_ADDS`] times.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn pin_is_complete(
        &self,
        stream: [u8; 16],
        blob_id: [u8; 16],
    ) -> Result<Option<bool>, CoreError> {
        let policy = *self.compaction_policy.lock();
        let mut db = self.db.lock();
        let Some(claim) = self.claim_of(&mut db, stream, blob_id)? else {
            return Ok(None);
        };
        if !self.engine.claim_stands(&db, &claim)? {
            return Ok(Some(false));
        }
        let forks = self.engine.claim_forks(&mut db, &stream, &claim)?;
        // How far a claim reaches in the other chain says nothing of this one.
        let mut held = self.engine.long_held(&db, &stream, &policy, true)?;
        held.retain(|device, _| !forks.contains(device));
        if !claim.reaches(&held) {
            return Ok(Some(false));
        }
        let forks = self.engine.forks(&mut db, &stream, &claim)?;
        let memory = PinMemory::of(&db, &stream)?;
        if !forks.is_subset(&memory.added) {
            return Ok(Some(false));
        }
        let lacks = self
            .engine
            .claim_lacks_entity(&db, &stream, &policy, &claim)?;
        Ok(Some(!lacks || memory.adds >= MAX_ADDS))
    }

    /// Remember what `record`, which the relay pins for `stream` as `blob_id`,
    /// claims. Returns whether a fork is known of in the stream, so that the
    /// record can hold what its frontier does not state.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn note_pin_claim(
        &self,
        stream: [u8; 16],
        blob_id: [u8; 16],
        record: &[u8],
    ) -> Result<bool, CoreError> {
        let claim = self
            .engine
            .pin_claim(&mut self.db.lock(), &stream, record)?;
        let forked = claim.names_entities();
        let mut looks = self.pin_looks.lock();
        looks.claims.insert(stream, (blob_id, claim));
        Ok(forked)
    }

    /// Whether this vault holds all that `record`, pinned for `stream`, does
    /// ([`Engine::holds_all_of`]).
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn holds_all_of(&self, stream: [u8; 16], record: &[u8]) -> Result<bool, CoreError> {
        Ok(self
            .engine
            .holds_all_of(&mut self.db.lock(), &stream, record)?)
    }

    /// Join the state of `record`, pinned for `stream`, unless this vault knows
    /// all that is in it: a device that added its side of a fork pins edits its
    /// frontier does not state ([`Engine::join_fork`]).
    ///
    /// This vault knows a record it has stored, since it wrote or applied that
    /// one, and one this process pinned. That this device signed it says less: a
    /// second copy of the vault signs with the same id, and so did this one
    /// before it was restored (#1589).
    /// Returns what it brought, or `None` for a record that is known or that
    /// this vault cannot read.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn join_pinned(
        &self,
        stream: [u8; 16],
        record: &[u8],
    ) -> Result<Option<ForkJoined>, CoreError> {
        let blob_id = blob_id_of(record);
        if self.published_snapshots.lock().get(&stream) == Some(&blob_id) {
            return Ok(None);
        }
        {
            let mut db = self.db.lock();
            let stored = self.engine.stream_snapshot(&db, &stream)?;
            if stored.is_some_and(|own| blob_id_of(&own) == blob_id) {
                return Ok(None);
            }
            let claim = self.engine.pin_claim(&mut db, &stream, record)?;
            if !self.engine.claim_stands(&db, &claim)? {
                return Ok(None);
            }
        }
        match self.join_fork(record) {
            Ok(joined) => Ok(Some(joined)),
            Err(CoreError::Engine(
                EngineError::SnapshotRefused { .. }
                | EngineError::UnknownDevice
                | EngineError::NewerBuild(_),
            )) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Why a record of `stream` could not be published now, if so, said without
    /// writing one ([`Self::seal_snapshot`]).
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn can_seal(&self, stream: [u8; 16]) -> Result<Option<NoSeal>, CoreError> {
        let db = self.db.lock();
        if !Engine::can_write_snapshot(&db, &stream)? {
            Ok(Some(NoSeal::Unstated))
        } else if self.engine.has_unsent(&db, &stream)? {
            Ok(Some(NoSeal::Unsent))
        } else {
            Ok(None)
        }
    }

    /// Write `stream`'s record at everything this vault holds now, to be
    /// published. It covers every pinned record this vault has read, and what
    /// it holds beside them.
    ///
    /// Whether this device is the stream's compactor is the caller's to ask.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn seal_snapshot(
        &self,
        stream: [u8; 16],
    ) -> Result<Result<Publishable, NoSeal>, CoreError> {
        let mut db = self.db.lock();
        if self.engine.has_unsent(&db, &stream)? {
            return Ok(Err(NoSeal::Unsent));
        }
        let record = self.engine.write_stream_snapshot(&mut db, &stream)?;
        let sealed = record.map(|record| Publishable {
            stream,
            blob_id: blob_id_of(&record),
            record,
        });
        Ok(sealed.ok_or(NoSeal::Unstated))
    }

    /// Remember that the relay pins `blob_id` as `stream`'s snapshot record.
    pub(crate) fn note_snapshot_published(&self, stream: [u8; 16], blob_id: [u8; 16]) {
        self.published_snapshots.lock().insert(stream, blob_id);
    }
}
