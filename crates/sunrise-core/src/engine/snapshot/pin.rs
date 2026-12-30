//! What a pinned record claims, what it takes from this replica to believe it,
//! and how a record of another history is joined (ADR-0084).
//!
//! # A fork
//!
//! Two chains of one device that differ from some place on are a fork: a vault
//! that was copied, or restored by a build from before ADR-0079, signed places
//! its device had used. A peer keeps the first op it holds at a place, so each
//! side has edits the other side's devices never get as ops, and no frontier
//! states both. A record can still carry both: the state of a record is a join
//! of what its ops wrote, each write under its own stamp. So a member's record
//! of another history is joined for its state, and everything but the forked
//! devices' places in its frontier. For those this replica keeps its own chain.

use std::collections::BTreeSet;

use rusqlite::{params, Connection, OptionalExtension, Transaction};
use sunrise_crypto::{decode_envelope, op_hash, FrontierEntry};
use sunrise_storage::Db;

use super::{
    adds, held_entries, in_tx, malformed, note_beyond, parse, refused, Entry, Record, RelayReach,
    SnapshotRefusal,
};
use crate::engine::chain::{fold_chain, held_op_hash, judge, root_at};
use crate::engine::compaction::{raise_floor, CompactionPolicy, Reach};
use crate::engine::ids::i64_of;
use crate::engine::joined_fork::{is_peer, note_joined};
use crate::engine::merge::{
    dump_stream_state, entities_of, long_held_entities, refuse_newer_doc_state,
};
use crate::engine::passed::Body;
use crate::engine::{Engine, EngineError, LogKeys};
use crate::events::DomainEvent;

/// How far a record says it reaches, and who says so.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct PinClaim {
    /// The frontier, or nothing for bytes this build cannot read as a record of
    /// the stream.
    entries: Vec<FrontierEntry>,
    /// The writer, where its signature checked out when the record was read.
    signed_by: Option<[u8; 16]>,
    /// The entities its state names, where a fork is known of in the stream and
    /// the body opened. The frontier does not say then what is in it.
    entities: Option<BTreeSet<[u8; 16]>>,
}

impl PinClaim {
    /// Whether the entities in the record count, since a fork is known of.
    pub(crate) fn names_entities(&self) -> bool {
        self.entities.is_some()
    }

    /// Whether it says it reaches everything `held` does.
    pub(crate) fn reaches(&self, held: &Reach) -> bool {
        held.iter().all(|(device, seq)| {
            self.entries
                .iter()
                .any(|e| e.device_id == *device && e.seq >= *seq)
        })
    }
}

/// What joining a record of another history came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ForkJoined {
    /// The devices whose chain in the record is not the one held here.
    pub(crate) forks: BTreeSet<[u8; 16]>,
    /// Whether this replica now holds everything the record does. It does not
    /// where the record retains an op, such as a focus record, at a place of a
    /// forked device: this replica holds another op there.
    pub(crate) whole: bool,
    /// Whether a cursor rose.
    pub(crate) raised: bool,
    /// Whether the merge state changed.
    pub(crate) grew: bool,
    /// Retained ops still missing here, so that nothing was joined yet.
    pub(crate) missing: usize,
}

/// The devices of `entries` whose chain differs from the one the vault `tx`
/// reads holds, at the last place both reach.
pub(super) fn disagreeing(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    entries: impl Iterator<Item = FrontierEntry>,
    now_ms: u64,
) -> rusqlite::Result<BTreeSet<[u8; 16]>> {
    let mut forks = BTreeSet::new();
    for e in entries {
        let held = cursor(tx, stream_id, &e.device_id)?;
        if held < e.seq {
            continue;
        }
        if root_at(tx, stream_id, &e.device_id, e.seq)?.is_none() {
            // A prefix from before migration 0034, not folded yet.
            fold_chain(tx, stream_id, &e.device_id, held, now_ms)?;
        }
        if root_at(tx, stream_id, &e.device_id, e.seq)?.is_some_and(|r| r != e.root) {
            forks.insert(e.device_id);
        }
    }
    Ok(forks)
}

/// The end of the contiguous prefix of `device` held in `stream_id`.
pub(in crate::engine) fn cursor(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    device: &[u8; 16],
) -> rusqlite::Result<u64> {
    let held: Option<i64> = tx
        .query_row(
            "SELECT last_applied_seq FROM sync_cursors WHERE stream_id = ?1 AND device_id = ?2",
            params![&stream_id[..], &device[..]],
            |r| r.get(0),
        )
        .optional()?;
    Ok(held.and_then(|n| u64::try_from(n).ok()).unwrap_or(0))
}

impl Engine {
    /// What `record`, which the relay pins for `stream_id`, claims.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn pin_claim(
        &self,
        db: &mut Db,
        stream_id: &[u8; 16],
        record: &[u8],
    ) -> Result<PinClaim, EngineError> {
        let Some(rec) = parse(record).ok().filter(|r| r.stream_id == *stream_id) else {
            return Ok(PinClaim::default());
        };
        let signed_by = match self.check_signature(db, &rec) {
            Ok(()) => Some(rec.generated_by),
            Err(EngineError::SnapshotRefused { .. }) => None,
            Err(e) => return Err(e),
        };
        let mut claim = PinClaim {
            entries: rec.entries.iter().map(|e| e.frontier_entry()).collect(),
            signed_by,
            entities: None,
        };
        if claim.signed_by.is_some() && !self.forks(db, stream_id, &claim)?.is_empty() {
            let keys = self.keychain.stream_keys_at(stream_id, rec.epoch);
            claim.entities = rec
                .open_body(&keys)
                .and_then(|(doc_state, _)| entities_of(&doc_state))
                .ok();
        }
        Ok(claim)
    }

    /// Whether `claim` counts for anything here: its signature checked out, and
    /// this replica does not hold its writer as revoked now. Without that no
    /// device applies the record, however far it says it reaches.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn claim_stands(&self, db: &Db, claim: &PinClaim) -> Result<bool, EngineError> {
        match &claim.signed_by {
            Some(writer) => Ok(!self.is_revoked(db.conn(), writer)?),
            None => Ok(false),
        }
    }

    /// The devices whose chain `claim` states otherwise than this replica
    /// holds it.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn claim_forks(
        &self,
        db: &mut Db,
        stream_id: &[u8; 16],
        claim: &PinClaim,
    ) -> Result<BTreeSet<[u8; 16]>, EngineError> {
        let now_ms = self.clock.now_ms();
        in_tx(db, |tx| {
            Ok(disagreeing(
                tx,
                stream_id,
                claim.entries.iter().copied(),
                now_ms,
            )?)
        })
    }

    /// The devices of `stream_id` with two chains, as far as this replica can
    /// tell: by what `claim` states, by what it has seen itself
    /// ([`Self::known_forks`]), or by a record pinned before.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn forks(
        &self,
        db: &mut Db,
        stream_id: &[u8; 16],
        claim: &PinClaim,
    ) -> Result<BTreeSet<[u8; 16]>, EngineError> {
        let mut forks = self.claim_forks(db, stream_id, claim)?;
        forks.extend(Self::known_forks(db, stream_id)?);
        forks.extend(PinMemory::of(db.conn(), stream_id)?.forked);
        Ok(forks)
    }

    /// Whether `claim` names no state of an entity this replica holds since
    /// `policy.repair_after_ms`. Its frontier may cover the op that made it all
    /// the same, where that is on the other side of a fork.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn claim_lacks_entity(
        &self,
        db: &Db,
        stream_id: &[u8; 16],
        policy: &CompactionPolicy,
        claim: &PinClaim,
    ) -> Result<bool, EngineError> {
        let Some(named) = &claim.entities else {
            return Ok(false);
        };
        let at_ms = i64_of(self.clock.now_ms().saturating_sub(policy.repair_after_ms));
        Ok(!long_held_entities(db.conn(), stream_id, at_ms)?.is_subset(named))
    }

    /// The devices this replica has seen two chains of in `stream_id`: by an op
    /// of the other one it received, or by another device's digest. A pinned record may have either side. What it states does not
    /// always say which: a longer chain has the shorter one's places too, and
    /// only its end is stated.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn known_forks(
        db: &Db,
        stream_id: &[u8; 16],
    ) -> rusqlite::Result<BTreeSet<[u8; 16]>> {
        let mut stmt = db.conn().prepare(&format!(
            "SELECT device_id FROM fork_evidence WHERE stream_id = ?1
             UNION SELECT device_id FROM chain_divergence WHERE stream_id = ?1 AND {}",
            is_peer("peer_device_id")
        ))?;
        let rows = stmt.query_map([&stream_id[..]], |r| r.get::<_, Vec<u8>>(0))?;
        rows.filter_map(|id| id.map(|id| <[u8; 16]>::try_from(id).ok()).transpose())
            .collect()
    }

    /// Whether this replica holds all that `record`, pinned for `stream_id`,
    /// says it reaches, over the same chains: a record it writes now can replace
    /// that one and lose nothing. As with [`super::covers`], bytes that are no
    /// record of the stream hold nothing, and a newer format's may hold
    /// anything.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn holds_all_of(
        &self,
        db: &mut Db,
        stream_id: &[u8; 16],
        record: &[u8],
    ) -> Result<bool, EngineError> {
        let rec = match parse(record) {
            Ok(rec) => rec,
            Err(EngineError::SnapshotRefused { .. }) => return Ok(true),
            Err(_) => return Ok(false),
        };
        if rec.stream_id != *stream_id {
            return Ok(true);
        }
        let now_ms = self.clock.now_ms();
        match in_tx(db, |tx| adds(tx, &rec, now_ms)) {
            Ok(adds) => Ok(!adds),
            Err(EngineError::SnapshotRefused { .. }) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Join `record`, which [`Self::apply_snapshot_into`] refused as
    /// [`SnapshotRefusal::OtherHistory`]: its state, the ops it retains, and
    /// its frontier but for the devices whose chain is another here, and for the
    /// places `reach` does not vouch for. The caller broadcasts `events`.
    ///
    /// The floor of each such device rises to the end of the prefix held here,
    /// which claims nothing new: every op below it is in the log or was
    /// folded. It is what makes the writes that came with the record part of
    /// the state a rebuild starts from, since no op of this log makes them
    /// again.
    ///
    /// # Errors
    /// Those of [`Self::apply_snapshot_into`], and storage failures.
    pub(crate) fn join_fork(
        &self,
        db: &mut Db,
        record: &[u8],
        reach: &RelayReach,
        events: &mut Vec<DomainEvent>,
    ) -> Result<ForkJoined, EngineError> {
        let rec = parse(record)?;
        self.check_writer(db, &rec)?;
        let keys = self.keychain.stream_keys_at(&rec.stream_id, rec.epoch);
        let (doc_state, retained) = rec.open_body(&keys)?;
        refuse_newer_doc_state(&doc_state)?;
        self.observe_frontier(&rec)?;
        self.read_retained(db, &retained, events)?;
        let now_ms = self.clock.now_ms();
        let entries = || rec.entries.iter().map(|e| e.frontier_entry());
        in_tx(db, |tx| {
            let forks = disagreeing(tx, &rec.stream_id, entries(), now_ms)?;
            let mut joined = ForkJoined {
                whole: true,
                raised: false,
                grew: false,
                missing: 0,
                forks,
            };
            for envelope in &retained {
                let env = decode_envelope(envelope).map_err(|_| malformed("retained op"))?;
                if !super::held_or_covered(tx, &env)? {
                    joined.missing += 1;
                } else if joined.forks.contains(&env.device_id) {
                    let hash = op_hash(&env).map_err(|_| malformed("retained op"))?;
                    let held = held_op_hash(tx, &env.stream_id, &env.device_id, env.seq)?;
                    joined.whole &= held == Some(hash);
                }
            }
            // What the record states of a chain it has otherwise: joined below,
            // or known of and not yet joined.
            for e in entries().filter(|e| joined.forks.contains(&e.device_id)) {
                let (stream, device) = (&rec.stream_id, &e.device_id);
                if joined.missing == 0 {
                    note_joined(tx, stream, device, e.seq, &e.root, now_ms)?;
                } else if let Some(held) = root_at(tx, stream, device, e.seq)? {
                    let by = &rec.generated_by;
                    judge(tx, stream, device, by, e.seq, &e.root, &held, now_ms)?;
                }
            }
            if joined.missing > 0 {
                return Ok(joined);
            }
            let beyond = self.beyond(tx, &rec, reach)?;
            let (kept, forked): (Vec<Entry>, Vec<Entry>) = rec
                .believed(&beyond)
                .into_iter()
                .partition(|e| !joined.forks.contains(&e.device));
            for e in &kept {
                joined.raised |= cursor(tx, &rec.stream_id, &e.device)? < e.floor.seq;
            }
            note_beyond(tx, &rec, &beyond)?;
            let before = dump_stream_state(tx, &rec.stream_id)?;
            let body = Body {
                doc_state: &doc_state,
                retained: &retained,
            };
            let (_, changed) = self.join_state(tx, LogKeys::Account, &rec, &kept, body, now_ms)?;
            for own in held_entries(tx, &rec.stream_id, now_ms)?.unwrap_or_default() {
                if forked.iter().any(|f| f.device == own.device) {
                    raise_floor(tx, &rec.stream_id, &own.device, &own.floor)?;
                }
            }
            joined.grew = dump_stream_state(tx, &rec.stream_id)? != before;
            if joined.grew {
                events.extend(changed);
            }
            Ok(joined)
        })
    }

    /// Whether a record of `stream_id` could be written now
    /// ([`Self::write_stream_snapshot`]), as far as can be said without writing
    /// one: no op is held above its device's contiguous prefix.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn can_write_snapshot(db: &Db, stream_id: &[u8; 16]) -> Result<bool, EngineError> {
        Ok(!holds_above_prefix(db.conn(), stream_id)?)
    }

    /// Whether this replica wrote an op of `stream_id` that the relay has not
    /// acknowledged. A record written now would cover it
    /// ([`Self::covers_unsent`]).
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn has_unsent(&self, db: &Db, stream_id: &[u8; 16]) -> Result<bool, EngineError> {
        Ok(self.first_unsent(db, stream_id)?.is_some())
    }

    /// The first place of this device in `stream_id` whose op the relay has not
    /// acknowledged.
    pub(super) fn first_unsent(
        &self,
        db: &Db,
        stream_id: &[u8; 16],
    ) -> rusqlite::Result<Option<u64>> {
        let me = self.keychain.device_id();
        let first: Option<i64> = db.conn().query_row(
            "SELECT MIN(o.seq) FROM outbox b JOIN ops o ON o.op_id = b.op_id
             WHERE b.acked_at_ms IS NULL AND o.stream_id = ?1 AND o.device_id = ?2",
            params![&stream_id[..], &me[..]],
            |r| r.get(0),
        )?;
        Ok(first.and_then(|n| u64::try_from(n).ok()))
    }

    /// Advance the clock past the frontier of `rec`, unless one of its stamps is
    /// further ahead than any clock may be.
    pub(super) fn observe_frontier(&self, rec: &Record) -> Result<(), EngineError> {
        if let Some(max) = rec.entries.iter().map(|e| e.floor.hlc).max() {
            self.hlc
                .observe(max)
                .map_err(|e| refused(SnapshotRefusal::ClockAhead, format!("hlc: {e}")))?;
        }
        Ok(())
    }
}

/// Whether an op of `stream_id` is held above its device's contiguous prefix. One
/// at a place no record may state ([`super::MAX_PLACE`]) does not count: its
/// device could otherwise stop every record of the stream for good.
pub(super) fn holds_above_prefix(
    conn: &Connection,
    stream_id: &[u8; 16],
) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (
            SELECT 1 FROM ops o
             LEFT JOIN sync_cursors c
               ON c.stream_id = o.stream_id AND c.device_id = o.device_id
             WHERE o.stream_id = ?1 AND o.seq > COALESCE(c.last_applied_seq, 0)
               AND o.seq <= ?2)",
        params![&stream_id[..], i64_of(super::MAX_PLACE)],
        |r| r.get(0),
    )
}

/// The [`PinMemory::retry_at_ms`] of a stream whose last look ended in a doubt.
/// No wait ends there, and none is waited out for it.
const AFTER_DOUBT: u64 = 1;

/// What this device remembers of a stream's pin, across restarts
/// (`pin_repairs`, migration 0065).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PinMemory {
    /// When the pin may be looked at again.
    pub(crate) next_look_ms: u64,
    /// How often in a row it could not be read or replaced, and until when it is
    /// left alone for that. [`AFTER_DOUBT`], with no failure, where the last look
    /// ended in a doubt.
    pub(crate) failures: u32,
    pub(crate) retry_at_ms: u64,
    /// The devices a pinned record had another chain of.
    pub(crate) forked: BTreeSet<[u8; 16]>,
    /// Those of them whose side held here is in a record this device pinned.
    pub(crate) added: BTreeSet<[u8; 16]>,
    /// The day since 1970 by which every repair of the stream with a fork in it
    /// is given back ([`Self::may_add`]). A vault from before that has a count of
    /// at most [`Self::MAX_ADDS`] here, which is a day long over.
    spent_until: u32,
}

fn day_of(ms: u64) -> u32 {
    u32::try_from(ms / (24 * 60 * 60 * 1000)).unwrap_or(u32::MAX)
}

fn ids(blob: &[u8]) -> BTreeSet<[u8; 16]> {
    blob.as_chunks().0.iter().copied().collect()
}

fn blob(ids: &BTreeSet<[u8; 16]>) -> Vec<u8> {
    ids.iter().flatten().copied().collect()
}

impl PinMemory {
    /// How many records this device pins in a row to repair one stream with a fork
    /// in it. A build that cannot join the other side replaces each, and the two
    /// would take turns every day.
    const MAX_ADDS: u32 = 8;
    /// After so many days one of them is given back. What this device still has to
    /// add then gets there, however often it was replaced before.
    const ADD_BACK_DAYS: u32 = 7;

    /// The days until every repair is given back. No more than there can be, unless
    /// the clock was ahead when one was made: then nothing counts.
    fn days_spent(&self, now_ms: u64) -> u32 {
        let days = self.spent_until.saturating_sub(day_of(now_ms));
        if days > Self::MAX_ADDS * Self::ADD_BACK_DAYS {
            0
        } else {
            days
        }
    }

    /// Whether this device may pin one more record to repair the stream with a fork
    /// in it: [`Self::MAX_ADDS`] at once, and then one each
    /// [`Self::ADD_BACK_DAYS`].
    pub(crate) fn may_add(&self, now_ms: u64) -> bool {
        self.days_spent(now_ms) <= (Self::MAX_ADDS - 1) * Self::ADD_BACK_DAYS
    }

    /// Remember that it pinned one.
    pub(crate) fn note_add(&mut self, now_ms: u64) {
        let most = Self::MAX_ADDS * Self::ADD_BACK_DAYS;
        let days = (self.days_spent(now_ms) + Self::ADD_BACK_DAYS).min(most);
        self.spent_until = day_of(now_ms).saturating_add(days);
    }

    /// Remember a look, and that the next one is due at `next_look_ms`, which
    /// `doubted` says is owed because this one settled nothing.
    pub(crate) fn note_look(&mut self, next_look_ms: u64, doubted: bool) {
        self.next_look_ms = next_look_ms;
        self.failures = 0;
        self.retry_at_ms = if doubted { AFTER_DOUBT } else { 0 };
    }

    /// Remember a failure, after which nothing is tried before `retry_at_ms`. A
    /// look that is owed after a doubt stays owed.
    pub(crate) fn note_failure(&mut self, retry_at_ms: u64) {
        if self.owes_a_look() {
            self.next_look_ms = 0;
        }
        self.failures = self.failures.saturating_add(1);
        self.retry_at_ms = retry_at_ms;
    }

    /// When the pin was last looked at to an end, where a look keeps it from the
    /// next for `every_ms`. Zero where none was, or the last ended in a doubt.
    pub(crate) fn looked_ms(&self, every_ms: u64) -> u64 {
        if self.owes_a_look() {
            0
        } else {
            self.next_look_ms.saturating_sub(every_ms)
        }
    }

    fn owes_a_look(&self) -> bool {
        self.failures == 0 && self.retry_at_ms == AFTER_DOUBT
    }

    /// What is remembered of `stream_id`'s pin.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn of(conn: &Connection, stream_id: &[u8; 16]) -> rusqlite::Result<Self> {
        let row = conn
            .query_row(
                "SELECT next_look_ms, failures, retry_at_ms, forked, added, adds
                 FROM pin_repairs WHERE stream_id = ?1",
                params![&stream_id[..]],
                |r| {
                    let ms = |i| {
                        Ok::<_, rusqlite::Error>(u64::try_from(r.get::<_, i64>(i)?).unwrap_or(0))
                    };
                    Ok(Self {
                        next_look_ms: ms(0)?,
                        failures: r.get(1)?,
                        retry_at_ms: ms(2)?,
                        forked: ids(&r.get::<_, Vec<u8>>(3)?),
                        added: ids(&r.get::<_, Vec<u8>>(4)?),
                        spent_until: r.get(5)?,
                    })
                },
            )
            .optional()?;
        Ok(row.unwrap_or_default())
    }

    /// Change what is remembered of `stream_id`'s pin.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn change(
        conn: &Connection,
        stream_id: &[u8; 16],
        change: impl FnOnce(&mut Self),
    ) -> rusqlite::Result<()> {
        let before = Self::of(conn, stream_id)?;
        let mut it = before.clone();
        change(&mut it);
        if it != before {
            conn.execute(
                "INSERT OR REPLACE INTO pin_repairs
                   (stream_id, next_look_ms, failures, retry_at_ms, forked, added, adds)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    &stream_id[..],
                    i64_of(it.next_look_ms),
                    it.failures,
                    i64_of(it.retry_at_ms),
                    blob(&it.forked),
                    blob(&it.added),
                    it.spent_until,
                ],
            )?;
        }
        Ok(())
    }

    /// Every stream a device has two histories of: its pin had another than this
    /// replica's, or an op or a digest that arrived here did.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn forked_streams(db: &Db) -> rusqlite::Result<Vec<[u8; 16]>> {
        let mut stmt = db.conn().prepare(&format!(
            "SELECT stream_id FROM pin_repairs WHERE length(forked) > 0
             UNION SELECT stream_id FROM fork_evidence
             UNION SELECT stream_id FROM chain_divergence WHERE {}
             ORDER BY 1",
            is_peer("peer_device_id")
        ))?;
        let rows = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0))?;
        rows.filter_map(|r| {
            r.map(|v| <[u8; 16]>::try_from(v.as_slice()).ok())
                .transpose()
        })
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::PinMemory;

    /// A count a vault has from before the days counts for nothing, and neither does a
    /// repair that was made while the clock was years ahead.
    #[test]
    fn repairs_are_spent_for_a_time_only() {
        const DAY: u64 = 24 * 60 * 60 * 1000;
        let now_ms = 20_000 * DAY;
        let mut it = PinMemory {
            spent_until: PinMemory::MAX_ADDS,
            ..PinMemory::default()
        };
        assert!(it.may_add(now_ms));
        for _ in 0..20 {
            it.note_add(now_ms);
        }
        assert!(!it.may_add(now_ms + 6 * DAY));
        assert!(it.may_add(now_ms + 7 * DAY));
        for _ in 0..20 {
            it.note_add(now_ms + 1000 * DAY);
        }
        assert!(it.may_add(now_ms));
        it.note_add(now_ms);
        assert_eq!(it.days_spent(now_ms), PinMemory::ADD_BACK_DAYS);
    }
}
