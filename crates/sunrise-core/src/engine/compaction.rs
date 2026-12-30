//! Client op-log compaction below a per-device floor (issue #330, ADR-0059,
//! `docs/04-storage/compaction.md`).
//!
//! # The floor
//!
//! Each `(stream, device)` prefix may have a [`Floor`]: every op of that
//! device in that stream at or below `seq` is *covered*. Its effect is in the
//! per-field merge state (ADR-0044) or its row is still held, and the floor's
//! chain root `root(device, seq)` (ADR-0043) stands for the whole prefix below
//! it. So a position below the floor is neither held nor missing, and the op
//! log reads the floor wherever it would have read the op at that position:
//!
//! - the contiguous prefix starts at `seq + 1` (`oplog::upsert_sync_cursor`);
//! - the chain root resumes from the floor's root (`chain::fold_chain`), and
//!   `root(device, seq)` and the op hash at `seq` read from it when the row is
//!   gone;
//! - a link or a head naming a covered position is not an expectation
//!   (`chain::check_links`), and a delivery at a covered position is a
//!   duplicate (`sync::apply_remote_all`);
//! - this device's next `seq` never falls to or below its own floor.
//!
//! This is the answer to the second blocker the compaction document named: a
//! hole below a floor is not a gap, because the chain root at the floor
//! commits to every op under it and a peer's digest is compared against it.
//!
//! # Compaction
//!
//! [`Engine::compact_op_log`] raises each floor to the highest position that
//! every known device has acknowledged in its stream digest, that is older
//! than the retention window, and that is strictly below this replica's own
//! tip, then deletes the ops under it whose whole effect is in the merge
//! state: the entity writes and old digests. It never deletes a parked op, an
//! op of a kind whose effect lives anywhere else (control ops, focus and
//! review records), a member of a group still waiting for the rest of it
//! (ADR-0065 §6), an op still waiting in the outbox, or an op that a
//! missing op's expectation was named by.
//!
//! Once every stream is folded, the version rows no op can still read are
//! pruned (ADR-0065 D25, `merge::prune`): a version whose op is gone, that no
//! register, head or projection reads, whose readers went with it, and that
//! every device that can still write has passed. [`Engine::passage`] gathers
//! what that rule reads of the other devices.
//!
//! # Known devices and the compactor
//!
//! A device is known in a stream when it is not revoked, was heard from within
//! the policy's window, and is either a member of the account or has written
//! in the stream. Its acknowledgement of another device's prefix is the last
//! frontier it published there ([`record_peer_frontier`]); this replica's own
//! is its sync cursor. The known device with the least id is the stream's
//! compactor, and it alone writes the stream's ordinary snapshots.
//! The one exception is a repair: any other device replaces a pinned record that
//! has lacked what it holds for longer than [`CompactionPolicy::repair_after_ms`]
//! ([`Engine::pin_may_lack_ops`], ADR-0084).

use rusqlite::{params, Connection, OptionalExtension, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use sunrise_cbor::hlc::Hlc;
use sunrise_crypto::decode_envelope;
use sunrise_id::registry::Merge;

use super::chain::{fold_chain, held_op_hash, root_at};
use super::ids::i64_of;
use super::merge::{prune_versions, Passage};
use super::passed::pass_old_gaps;
use super::snapshot::{snapshot_reach, PinMemory};
use super::{Engine, EngineError};
use crate::bytes::hex_short;
use sunrise_storage::Db;

/// The op-log `inner_kind` of a stream digest, which carries no entity state
/// and is superseded by the next one: compactable once acknowledged.
const DIGEST_KIND: &str = "stream.digest";

/// Op-log kinds a local command once wrote that are not the registry's
/// kind for the op they logged. A defer is a full-state `TaskUpdate`, and
/// until every command logged its op's own kind (ADR-0065 PR 3) a local
/// defer was logged as `task.defer`, so a vault keeps such rows from then.
const LEGACY_LOCAL_KINDS: &[&str] = &["task.defer"];

/// The op-log kinds whose whole effect is in the merge state (ADR-0044), and
/// so the only kinds compaction deletes: every op, legacy full-state or
/// `Patch`, of an entity the registry merges field by field and projects to a
/// row, and the stream digest. Everything else is kept. Control ops carry
/// trust and keys, focus and review ops write append-only records, and a kind
/// this build does not know is parked.
///
/// Read off the registry rather than listed, so an entity added to it is
/// compacted, or not, by the rule rather than by somebody remembering to.
/// The one exception is [`LEGACY_LOCAL_KINDS`], kinds no op is logged as
/// any more, which would otherwise keep a defer from ever being compacted.
pub(super) fn compactable_kinds() -> Vec<String> {
    let mut kinds = vec![DIGEST_KIND.to_owned()];
    kinds.extend(LEGACY_LOCAL_KINDS.iter().map(|k| (*k).to_owned()));
    for spec in &sunrise_id::registry::ENTITIES {
        if spec.merge != Merge::Lww || spec.storage().is_none() {
            continue;
        }
        kinds.extend(spec.ops.iter().map(|op| op.inner_kind.to_owned()));
        kinds.push(format!("{}.patch", spec.tag));
    }
    kinds
}

/// The `IN (...)` list of [`compactable_kinds`], for a statement. Each kind is
/// a registry literal of `[a-z_.]`, so quoting it is safe.
fn compactable_sql() -> String {
    compactable_kinds()
        .iter()
        .map(|k| format!("'{k}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// One `(stream, device)` floor: see the module docs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Floor {
    /// Every op at or below this seq is covered.
    pub(super) seq: u64,
    /// The `op_hash` of the op at `seq`.
    pub(super) op_hash: [u8; 32],
    /// `root(device, seq)`.
    pub(super) root: [u8; 32],
    /// The stamp of the op at `seq`, which bounds every op the floor covers.
    pub(super) hlc: Hlc,
}

fn u64_of(n: i64) -> u64 {
    u64::try_from(n).unwrap_or(0)
}

/// The floor of `(stream_id, device_id)`, if it has one.
pub(super) fn floor_of(
    conn: &Connection,
    stream_id: &[u8; 16],
    device_id: &[u8; 16],
) -> rusqlite::Result<Option<Floor>> {
    let row: Option<Option<Floor>> = conn
        .query_row(
            "SELECT seq, op_hash, root, hlc_ms, hlc_logical FROM compaction_floor
             WHERE stream_id = ?1 AND device_id = ?2",
            params![&stream_id[..], &device_id[..]],
            |r| {
                let h: Vec<u8> = r.get(1)?;
                let root: Vec<u8> = r.get(2)?;
                Ok(
                    match (
                        <[u8; 32]>::try_from(h.as_slice()),
                        <[u8; 32]>::try_from(root.as_slice()),
                    ) {
                        (Ok(op_hash), Ok(root)) => Some(Floor {
                            seq: u64_of(r.get(0)?),
                            op_hash,
                            root,
                            hlc: Hlc {
                                physical_ms: u64_of(r.get(3)?),
                                logical: u32::try_from(r.get::<_, i64>(4)?).unwrap_or(0),
                            },
                        }),
                        _ => None,
                    },
                )
            },
        )
        .optional()?;
    Ok(row.flatten())
}

/// The floor's `seq`, or 0 where there is none.
pub(super) fn floor_seq(
    conn: &Connection,
    stream_id: &[u8; 16],
    device_id: &[u8; 16],
) -> rusqlite::Result<u64> {
    Ok(floor_of(conn, stream_id, device_id)?.map_or(0, |f| f.seq))
}

/// Raise the floor of `(stream_id, device_id)` to `floor`. A floor never
/// falls: returns `false` and writes nothing when the held floor is at or
/// above `floor.seq`.
pub(super) fn raise_floor(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    device_id: &[u8; 16],
    floor: &Floor,
) -> rusqlite::Result<bool> {
    if floor_seq(tx, stream_id, device_id)? >= floor.seq {
        return Ok(false);
    }
    tx.execute(
        "INSERT INTO compaction_floor
           (stream_id, device_id, seq, op_hash, root, hlc_ms, hlc_logical)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(stream_id, device_id) DO UPDATE SET
           seq = excluded.seq, op_hash = excluded.op_hash, root = excluded.root,
           hlc_ms = excluded.hlc_ms, hlc_logical = excluded.hlc_logical",
        params![
            &stream_id[..],
            &device_id[..],
            i64_of(floor.seq),
            &floor.op_hash[..],
            &floor.root[..],
            i64_of(floor.hlc.physical_ms),
            i64::from(floor.hlc.logical),
        ],
    )?;
    Ok(true)
}

/// The greatest stamp any floor bounds, for [`Engine::prime_hlc`].
pub(super) fn max_floor_hlc(conn: &Connection) -> rusqlite::Result<Option<Hlc>> {
    conn.query_row(
        "SELECT hlc_ms, hlc_logical FROM compaction_floor
         ORDER BY hlc_ms DESC, hlc_logical DESC LIMIT 1",
        [],
        |r| {
            Ok(Hlc {
                physical_ms: u64_of(r.get(0)?),
                logical: u32::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
            })
        },
    )
    .optional()
}

/// Record `peer`'s published frontier in `stream_id` as its acknowledgement
/// of each device's prefix. Never lowers what a later digest already said: a
/// relay can deliver an older digest after a newer one.
pub(super) fn record_peer_frontier(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    peer: &[u8; 16],
    entries: &[([u8; 16], u64)],
    at_ms: u64,
) -> rusqlite::Result<()> {
    for (device, seq) in entries {
        tx.execute(
            "INSERT INTO peer_frontiers (stream_id, peer_device_id, device_id, seq, recorded_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(stream_id, peer_device_id, device_id) DO UPDATE SET
               seq = MAX(seq, excluded.seq),
               recorded_at_ms = MAX(recorded_at_ms, excluded.recorded_at_ms)",
            params![
                &stream_id[..],
                &peer[..],
                &device[..],
                i64_of(*seq),
                i64_of(at_ms)
            ],
        )?;
    }
    Ok(())
}

/// What [`Engine::compact_op_log`] may fold, and when.
///
/// Every field is a bound a deployment may move; [`Default`] is the design of
/// record's numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactionPolicy {
    /// An op is folded only once its stamp is older than this. Default: 30
    /// days, the relay's own retention window.
    pub retention_ms: u64,
    /// A device not heard from for this long is no longer a known device, and
    /// stops holding compaction back. Default: 30 days.
    pub known_device_window_ms: u64,
    /// The compactor rewrites a stream's snapshot at most this often. Default:
    /// one day.
    pub snapshot_every_ms: u64,
    /// A device that is not the compactor replaces the relay's pinned snapshot
    /// of a stream once it has held an op that record lacks for this long
    /// (ADR-0084). Default: 7 days.
    pub repair_after_ms: u64,
    /// How often such a device looks for one, at most. Default: one day.
    pub repair_every_ms: u64,
    /// A device goes on past a gap in another's log, or its own, once the op above
    /// the gap has been here for this long (ADR-0086 §9). Longer than the relay
    /// keeps an op, so that nothing can fill the gap any more. Default: 37 days.
    pub pass_gap_after_ms: u64,
}

/// One day, in milliseconds.
const DAY_MS: u64 = 24 * 60 * 60 * 1000;

impl Default for CompactionPolicy {
    fn default() -> Self {
        Self {
            retention_ms: 30 * DAY_MS,
            known_device_window_ms: 30 * DAY_MS,
            snapshot_every_ms: DAY_MS,
            repair_after_ms: 7 * DAY_MS,
            repair_every_ms: DAY_MS,
            pass_gap_after_ms: 37 * DAY_MS,
        }
    }
}

/// What one [`Engine::compact_op_log`] run did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CompactionReport {
    /// `(stream, device)` floors that rose.
    pub floors_raised: u64,
    /// Op rows deleted.
    pub ops_removed: u64,
    /// Snapshots this replica wrote as a stream's compactor.
    pub snapshots_written: u64,
    /// Version rows pruned because every device that can still write has
    /// passed them (ADR-0065 D25).
    pub versions_pruned: u64,
}

/// What the record the relay pins for a stream may lack, as far as this vault
/// can tell ([`Engine::pin_may_lack_ops`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PinMayLack {
    /// Nothing, or this replica is the compactor and writes the record itself.
    Nothing,
    /// An op that is not a digest, or a side of a fork.
    Ops,
    /// Whatever the compactor cannot write: it has not acknowledged a digest
    /// held here, and one it lacks below an op it holds stops its records
    /// (#1607).
    Digest {
        /// Since when that digest is held here.
        since_ms: u64,
        /// How many known devices write the record before this one does.
        turn: u64,
    },
}

impl PinMayLack {
    /// Whether to look at the pin now, where `looked_ms` is when that was last
    /// done.
    ///
    /// A digest nobody has acknowledged is what an idle account is left with as
    /// well, so for one the wait doubles, from the week after which any op is
    /// overdue to two. The pin then takes up what it lacks within three weeks of
    /// when it was written, and the relay keeps it for thirty days. The members
    /// take turns, a day apart: the first that can write a record does, and the
    /// others find it.
    pub(crate) fn is_due(self, policy: &CompactionPolicy, looked_ms: u64, now_ms: u64) -> bool {
        let Self::Digest { since_ms, turn } = self else {
            return self == Self::Ops;
        };
        let after = policy.repair_after_ms;
        let turn_ms = turn.saturating_mul(policy.repair_every_ms).min(after);
        let first_ms = since_ms.saturating_add(after).saturating_add(turn_ms);
        // A look that is still to come was stamped by a clock put back since.
        if looked_ms < first_ms || looked_ms > now_ms {
            return now_ms >= first_ms;
        }
        let wait_ms = (looked_ms - since_ms).min(after.saturating_mul(2));
        now_ms - looked_ms >= wait_ms
    }
}

/// How far something reaches in one stream: by device, the last seq of its
/// prefix.
pub(crate) type Reach = BTreeMap<[u8; 16], u64>;

/// Whether `far` reaches everything `near` does.
fn reaches(far: &Reach, near: &Reach) -> bool {
    near.iter()
        .all(|(device, seq)| far.get(device).is_some_and(|f| f >= seq))
}

/// One `(device_id, seq)` row of a [`Reach`].
pub(super) fn reach_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Option<([u8; 16], u64)>> {
    let device: Vec<u8> = r.get(0)?;
    let seq = u64_of(r.get(1)?);
    Ok(<[u8; 16]>::try_from(device.as_slice())
        .ok()
        .map(|device| (device, seq)))
}

/// When `device` was last heard from: the newest stamp among its tips, its
/// floors and the digests it published. `None` for a device never heard from.
pub(super) fn last_heard(conn: &Connection, device: &[u8; 16]) -> rusqlite::Result<Option<u64>> {
    let v: Option<i64> = conn.query_row(
        "SELECT MAX(t) FROM (
            SELECT o.ts_ms AS t FROM sync_cursors c
              JOIN ops o ON o.stream_id = c.stream_id AND o.device_id = c.device_id
                        AND o.seq = c.last_applied_seq
             WHERE c.device_id = ?1
            UNION ALL
            SELECT hlc_ms FROM compaction_floor WHERE device_id = ?1
            UNION ALL
            SELECT recorded_at_ms FROM peer_frontiers WHERE peer_device_id = ?1
         )",
        params![&device[..]],
        |r| r.get(0),
    )?;
    Ok(v.and_then(|v| u64::try_from(v).ok()))
}

/// Since when this replica holds an op of `device` in `stream_id` above `from`
/// and up to `to`, by [`Engine::long_held`]'s count.
fn held_since(
    conn: &Connection,
    stream_id: &[u8; 16],
    device: &[u8; 16],
    from: u64,
    to: u64,
) -> rusqlite::Result<u64> {
    let since: Option<i64> = conn.query_row(
        "SELECT MIN(at_ms) FROM (
            SELECT MAX(o.received_at, COALESCE(b.acked_at_ms, 0)) AS at_ms FROM ops o
              LEFT JOIN outbox b ON b.op_id = o.op_id
             WHERE o.stream_id = ?1 AND o.device_id = ?2 AND o.seq > ?3 AND o.seq <= ?4
            UNION ALL
            SELECT hlc_ms FROM compaction_floor
             WHERE stream_id = ?1 AND device_id = ?2 AND seq > ?3
         )",
        params![&stream_id[..], &device[..], i64_of(from), i64_of(to)],
        |r| r.get(0),
    )?;
    Ok(since.map_or(0, u64_of))
}

impl Engine {
    /// The known devices of `stream_id`, sorted by id, this replica always
    /// among them: see the module docs.
    pub(super) fn known_devices(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        now_ms: u64,
        window_ms: u64,
    ) -> rusqlite::Result<BTreeSet<[u8; 16]>> {
        let me = self.keychain.device_id();
        let head = self.current_identity(tx)?.identity_id;
        let candidates: Vec<Vec<u8>> = {
            let mut stmt = tx.prepare(
                "SELECT d.device_id FROM devices d
                 WHERE (d.identity_id = ?1
                        OR EXISTS (SELECT 1 FROM sync_cursors c
                                   WHERE c.stream_id = ?2 AND c.device_id = d.device_id))
                   AND NOT EXISTS (SELECT 1 FROM device_revocations r
                                   WHERE r.device_id = d.device_id)",
            )?;
            let rows = stmt.query_map(params![&head[..], &stream_id[..]], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let horizon = now_ms.saturating_sub(window_ms);
        let mut known = BTreeSet::from([me]);
        for raw in candidates {
            let Ok(device) = <[u8; 16]>::try_from(raw.as_slice()) else {
                continue;
            };
            if device == me {
                continue;
            }
            if last_heard(tx, &device)?.is_some_and(|t| t >= horizon) {
                known.insert(device);
            }
        }
        Ok(known)
    }

    /// The highest seq of `device`'s prefix in `stream_id` that every device
    /// in `known` has acknowledged.
    fn acknowledged(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        device: &[u8; 16],
        known: &BTreeSet<[u8; 16]>,
        own_cursor: u64,
    ) -> rusqlite::Result<u64> {
        let me = self.keychain.device_id();
        let mut ack = own_cursor;
        for k in known {
            if *k == me {
                continue;
            }
            let seq: Option<i64> = tx
                .query_row(
                    "SELECT seq FROM peer_frontiers
                     WHERE stream_id = ?1 AND peer_device_id = ?2 AND device_id = ?3",
                    params![&stream_id[..], &k[..], &device[..]],
                    |r| r.get(0),
                )
                .optional()?;
            ack = ack.min(seq.map_or(0, u64_of));
        }
        Ok(ack)
    }

    /// Fold this replica's op log below every floor the policy allows, and
    /// write a snapshot of each stream this replica is the compactor of and
    /// whose last snapshot is older than `policy.snapshot_every_ms`. See the
    /// module docs for what is deleted and what never is.
    ///
    /// Each stream is folded in its own transaction, so a failure leaves
    /// every stream before it compacted and every stream after it as it was.
    /// A run that deleted any row ends with [`Db::incremental_vacuum`], which
    /// returns the pages the folds freed to the filesystem.
    ///
    /// # Errors
    /// Storage failures.
    pub fn compact_op_log(
        &self,
        db: &mut Db,
        policy: &CompactionPolicy,
    ) -> Result<CompactionReport, EngineError> {
        let now_ms = self.clock.now_ms();
        let me = self.keychain.device_id();
        let streams = Self::held_streams(db)?;
        let mut report = CompactionReport::default();
        let mut compacts = Vec::new();
        for stream_id in streams {
            let (raised, removed, compactor) = db.with_tx(|tx| {
                pass_old_gaps(tx, &stream_id, &me, policy, now_ms)?;
                self.compact_stream(tx, &stream_id, policy, now_ms)
            })?;
            report.floors_raised += raised;
            report.ops_removed += removed;
            if compactor {
                compacts.push(stream_id);
            }
        }
        // After every stream's floor has risen, since an entity's versions
        // can be in more than one stream, and before the snapshots, which
        // then carry only what is left (ADR-0065 D25).
        report.versions_pruned = db.with_tx(|tx| {
            let passage = self.passage(tx, now_ms, policy)?;
            prune_versions(tx, &passage)
        })?;
        for stream_id in compacts {
            if self.snapshot_due(db, &stream_id, policy, now_ms)?
                && self.write_stream_snapshot(db, &stream_id)?.is_some()
            {
                report.snapshots_written += 1;
            }
        }
        if report.ops_removed > 0 || report.versions_pruned > 0 {
            // Every stream's deletes have committed; hand the pages they
            // freed back to the filesystem so the file shrinks (#461).
            db.incremental_vacuum()?;
        }
        if report.ops_removed > 0 || report.versions_pruned > 0 || report.snapshots_written > 0 {
            tracing::info!(
                ev = "core.compaction.done",
                n_devices = report.floors_raised,
                n_ops = report.ops_removed,
                n_versions = report.versions_pruned,
                "the op log was folded below its acknowledged floors"
            );
        }
        Ok(report)
    }

    /// What [`prune_versions`] reads of the log and of the other devices
    /// (`merge::prune`'s rule (a), (d) and (e), ADR-0065 D25): every
    /// floor, cursor and published frontier, the devices that can still
    /// write, and those with an op this replica holds unapplied.
    ///
    /// A device can still write when it is not revoked, or was revoked
    /// less than `policy.retention_ms` ago: the relay refuses a revoked
    /// device's uploads, and keeps what it took before for no longer than
    /// that. Silence does not stop a device writing, so unlike the known
    /// devices of the op-log floor, a device silent for any time holds
    /// pruning back until it is heard from again or revoked.
    pub(super) fn passage(
        &self,
        tx: &Transaction<'_>,
        now_ms: u64,
        policy: &CompactionPolicy,
    ) -> rusqlite::Result<Passage> {
        let me = self.keychain.device_id();
        let id16 = |raw: Vec<u8>| <[u8; 16]>::try_from(raw.as_slice()).ok();
        let mut passage = Passage::default();
        {
            let mut stmt = tx.prepare("SELECT stream_id, device_id, seq FROM compaction_floor")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                if let (Some(s), Some(d)) = (id16(r.get(0)?), id16(r.get(1)?)) {
                    passage.floors.insert((s, d), u64_of(r.get(2)?));
                }
            }
        }
        {
            let mut stmt =
                tx.prepare("SELECT stream_id, device_id, last_applied_seq FROM sync_cursors")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                if let (Some(s), Some(d)) = (id16(r.get(0)?), id16(r.get(1)?)) {
                    passage.cursors.insert((s, d), u64_of(r.get(2)?));
                }
            }
        }
        {
            let mut stmt =
                tx.prepare("SELECT stream_id, peer_device_id, device_id, seq FROM peer_frontiers")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                if let (Some(s), Some(p), Some(d)) =
                    (id16(r.get(0)?), id16(r.get(1)?), id16(r.get(2)?))
                {
                    passage.acks.insert((s, p, d), u64_of(r.get(3)?));
                }
            }
        }
        {
            let mut stmt = tx.prepare(
                "SELECT d.device_id FROM devices d
                 WHERE NOT EXISTS (SELECT 1 FROM device_revocations r
                                   WHERE r.device_id = d.device_id AND r.recorded_at_ms <= ?1)",
            )?;
            let horizon = i64_of(now_ms.saturating_sub(policy.retention_ms));
            let mut rows = stmt.query(params![horizon])?;
            while let Some(r) = rows.next()? {
                if let Some(d) = id16(r.get(0)?) {
                    passage.writers.insert(d);
                }
            }
        }
        {
            let mut stmt = tx.prepare(
                "SELECT o.device_id FROM ops o JOIN parked_ops p ON p.op_id = o.op_id
                 UNION SELECT device FROM pending_groups WHERE applied = 0",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                if let Some(d) = id16(r.get(0)?) {
                    passage.stuck.insert(d);
                }
            }
            let mut stmt = tx.prepare("SELECT envelope FROM deferred_ops")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                if let Ok(env) = decode_envelope(&r.get::<_, Vec<u8>>(0)?) {
                    passage.stuck.insert(env.device_id);
                }
            }
        }
        // A device with an op held here can still write whatever it was.
        passage.writers.extend(passage.stuck.iter().copied());
        passage.writers.remove(&me);
        Ok(passage)
    }

    /// Whether this replica is `stream_id`'s compactor now: the known device
    /// with the least id (ADR-0059 §5). It publishes the stream's snapshot
    /// record (ADR-0068), and a device the election has moved past never pins
    /// its older record over its successor's. Another device pins one only to
    /// repair a pin that has long lacked what it holds, and then one that covers
    /// both (ADR-0084).
    ///
    /// # Errors
    /// Storage failures.
    pub fn is_stream_compactor(
        &self,
        db: &mut Db,
        stream_id: &[u8; 16],
        policy: &CompactionPolicy,
    ) -> Result<bool, EngineError> {
        let now_ms = self.clock.now_ms();
        let me = self.keychain.device_id();
        Ok(db.with_tx(|tx| {
            Ok(self
                .known_devices(tx, stream_id, now_ms, policy.known_device_window_ms)?
                .first()
                == Some(&me))
        })?)
    }

    /// Every stream this replica holds an op of.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn held_streams(db: &Db) -> Result<Vec<[u8; 16]>, EngineError> {
        let mut stmt = db
            .conn()
            .prepare("SELECT DISTINCT stream_id FROM sync_cursors ORDER BY stream_id")?;
        let rows = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0))?;
        Ok(rows
            .filter_map(|r| r.ok().and_then(|v| <[u8; 16]>::try_from(v.as_slice()).ok()))
            .collect())
    }

    /// How far, by device, this replica has held each prefix of `stream_id`
    /// for `policy.repair_after_ms`. An op counts from when it arrived here,
    /// and one of this replica's own from when the relay had it, so that what
    /// was just synced after an absence is not old. A floor, whose op is gone,
    /// counts from its stamp. Without `digests`, a stream digest reaches
    /// nowhere by itself.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn long_held(
        &self,
        db: &Db,
        stream_id: &[u8; 16],
        policy: &CompactionPolicy,
        digests: bool,
    ) -> Result<Reach, EngineError> {
        let before = i64_of(self.clock.now_ms().saturating_sub(policy.repair_after_ms));
        let mut stmt = db.conn().prepare(
            "SELECT device_id, MAX(seq) FROM (
                SELECT o.device_id, o.seq FROM ops o
                  JOIN sync_cursors c
                    ON c.stream_id = o.stream_id AND c.device_id = o.device_id
                 WHERE o.stream_id = ?1 AND o.seq <= c.last_applied_seq
                   AND o.received_at <= ?2
                   AND (?3 OR o.inner_kind <> ?4)
                   AND NOT EXISTS (SELECT 1 FROM outbox b WHERE b.op_id = o.op_id
                                    AND (b.acked_at_ms IS NULL OR b.acked_at_ms > ?2))
                UNION ALL
                SELECT device_id, seq FROM compaction_floor
                 WHERE stream_id = ?1 AND hlc_ms <= ?2
             ) GROUP BY device_id",
        )?;
        let rows = stmt.query_map(
            params![&stream_id[..], before, digests, DIGEST_KIND],
            reach_row,
        )?;
        Ok(rows
            .filter_map(Result::transpose)
            .collect::<Result<_, _>>()?)
    }

    /// Whether the record the relay pins for `stream_id` may have lacked an op
    /// of this replica's for `policy.repair_after_ms`, by what this vault holds
    /// alone (ADR-0084 §2): another device is the stream's compactor, and has
    /// acknowledged less than this replica has held for that long, or a device
    /// has two chains ([`Self::known_forks`]), and then no frontier says what the
    /// record holds. A digest the compactor has not acknowledged is told apart:
    /// no device acknowledges one until there is an edit to acknowledge with it,
    /// so that alone says little.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn pin_may_lack_ops(
        &self,
        db: &mut Db,
        stream_id: &[u8; 16],
        policy: &CompactionPolicy,
    ) -> Result<PinMayLack, EngineError> {
        let now_ms = self.clock.now_ms();
        let known = db.with_tx(|tx| {
            self.known_devices(tx, stream_id, now_ms, policy.known_device_window_ms)
        })?;
        let me = self.keychain.device_id();
        let Some(compactor) = known.first().filter(|d| **d != me) else {
            return Ok(PinMayLack::Nothing);
        };
        if !Self::known_forks(db, stream_id)?.is_empty()
            || !PinMemory::of(db.conn(), stream_id)?.forked.is_empty()
        {
            return Ok(PinMayLack::Ops);
        }
        let mut acked: Reach = {
            let mut stmt = db.conn().prepare(
                "SELECT device_id, seq FROM peer_frontiers
                 WHERE stream_id = ?1 AND peer_device_id = ?2",
            )?;
            let rows = stmt.query_map(params![&stream_id[..], &compactor[..]], reach_row)?;
            rows.filter_map(Result::transpose)
                .collect::<Result<_, _>>()?
        };
        // A record of the compactor's that was applied here says it too.
        if let Some(record) = Self::snapshot_by(db, stream_id, compactor)? {
            for (device, seq) in snapshot_reach(&record, stream_id).unwrap_or_default() {
                let known = acked.entry(device).or_default();
                *known = seq.max(*known);
            }
        }
        // It holds what it wrote itself.
        acked.insert(*compactor, u64::MAX);
        if !reaches(&acked, &self.long_held(db, stream_id, policy, false)?) {
            return Ok(PinMayLack::Ops);
        }
        let mut since_ms = None;
        for (device, seq) in self.long_held(db, stream_id, policy, true)? {
            let from = acked.get(&device).copied().unwrap_or(0);
            if from < seq {
                let held = held_since(db.conn(), stream_id, &device, from, seq)?;
                since_ms = Some(since_ms.map_or(held, |at: u64| at.min(held)));
            }
        }
        let before = known.iter().take_while(|d| **d != me).count();
        Ok(
            since_ms.map_or(PinMayLack::Nothing, |since_ms| PinMayLack::Digest {
                since_ms,
                // The compactor's is not a turn.
                turn: u64::try_from(before.saturating_sub(1)).unwrap_or(u64::MAX),
            }),
        )
    }

    /// Whether this replica's stored snapshot of `stream_id` is missing or
    /// older than the policy allows.
    fn snapshot_due(
        &self,
        db: &Db,
        stream_id: &[u8; 16],
        policy: &CompactionPolicy,
        now_ms: u64,
    ) -> Result<bool, EngineError> {
        let last: Option<i64> = db
            .conn()
            .query_row(
                "SELECT generated_at_ms FROM stream_snapshots
                 WHERE stream_id = ?1 AND generated_by = ?2",
                params![&stream_id[..], &self.keychain.device_id()[..]],
                |r| r.get(0),
            )
            .optional()?;
        Ok(last.is_none_or(|t| now_ms.saturating_sub(u64_of(t)) >= policy.snapshot_every_ms))
    }

    /// Fold one stream. Returns the floors raised, the rows deleted, and
    /// whether this replica is the stream's compactor.
    #[allow(
        clippy::too_many_lines,
        reason = "its steps run in order over shared locals; splitting it is a refactor of its own"
    )]
    fn compact_stream(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        policy: &CompactionPolicy,
        now_ms: u64,
    ) -> rusqlite::Result<(u64, u64, bool)> {
        let me = self.keychain.device_id();
        let known = self.known_devices(tx, stream_id, now_ms, policy.known_device_window_ms)?;
        let compactor = known.first() == Some(&me);
        let cutoff = now_ms.saturating_sub(policy.retention_ms);
        let cursors: Vec<(Vec<u8>, i64)> = {
            let mut stmt = tx.prepare(
                "SELECT device_id, last_applied_seq FROM sync_cursors
                 WHERE stream_id = ?1 ORDER BY device_id",
            )?;
            let rows = stmt.query_map(params![&stream_id[..]], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let kinds = compactable_sql();
        let mut raised = 0;
        let mut removed = 0;
        for (raw, cursor) in cursors {
            let Ok(device) = <[u8; 16]>::try_from(raw.as_slice()) else {
                continue;
            };
            let cursor = u64_of(cursor);
            // Strictly below the tip, so the tip's row stays: it is what the
            // next op's link names and what `prime_hlc` restores the clock
            // from.
            let limit = self
                .acknowledged(tx, stream_id, &device, &known, cursor)?
                .min(cursor.saturating_sub(1));
            let current = floor_seq(tx, stream_id, &device)?;
            if limit <= current {
                continue;
            }
            let target: Option<(i64, Vec<u8>, i64)> = tx
                .query_row(
                    "SELECT seq, envelope, ts_ms FROM ops
                     WHERE stream_id = ?1 AND device_id = ?2 AND seq > ?3 AND seq <= ?4
                       AND ts_ms <= ?5
                     ORDER BY seq DESC LIMIT 1",
                    params![
                        &stream_id[..],
                        &device[..],
                        i64_of(current),
                        i64_of(limit),
                        i64_of(cutoff)
                    ],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let Some((target, envelope, ts_ms)) = target else {
                continue;
            };
            let target = u64_of(target);
            // A prefix from before migration 0034 may not have its roots yet.
            fold_chain(tx, stream_id, &device, cursor, now_ms)?;
            let (Some(op_hash), Some(root)) = (
                held_op_hash(tx, stream_id, &device, target)?,
                root_at(tx, stream_id, &device, target)?,
            ) else {
                continue;
            };
            let hlc = decode_envelope(&envelope).map_or(
                Hlc {
                    physical_ms: u64_of(ts_ms),
                    logical: 0,
                },
                |env| env.hlc,
            );

            // Every op deleted here has been folded into the merge state,
            // which keeps what it wrote: a row is the fold's output (ADR-0065
            // §5), and a vault holding a row no op of its log folded was
            // rebuilt at open (`Engine::rebuild_if_stale`). Its version rows
            // stay until `prune_versions` finds them passed (ADR-0065 D25),
            // after every stream has been folded. A member of a group still waiting
            // for the rest of it has not been folded, and is kept (§6, §8).
            let predicate = format!(
                "stream_id = ?1 AND device_id = ?2 AND seq <= ?3
                 AND applied_at IS NOT NULL
                 AND inner_kind IN ({kinds})
                 AND op_id NOT IN (SELECT op_id FROM parked_ops)
                 AND op_id NOT IN (SELECT op_id FROM pending_groups WHERE applied = 0)
                 AND op_id NOT IN (SELECT op_id FROM outbox WHERE acked_at_ms IS NULL)
                 AND op_id NOT IN (SELECT named_by FROM chain_expected)"
            );
            let key = params![&stream_id[..], &device[..], i64_of(target)];

            raise_floor(
                tx,
                stream_id,
                &device,
                &Floor {
                    seq: target,
                    op_hash,
                    root,
                    hlc,
                },
            )?;
            raised += 1;
            tx.execute(
                &format!(
                    "DELETE FROM outbox WHERE op_id IN (SELECT op_id FROM ops WHERE {predicate})"
                ),
                key,
            )?;
            tx.execute(
                &format!(
                    "DELETE FROM op_dep WHERE op_id IN (SELECT op_id FROM ops WHERE {predicate})"
                ),
                key,
            )?;
            let n = tx.execute(&format!("DELETE FROM ops WHERE {predicate}"), key)?;
            removed += n as u64;
            tracing::debug!(
                ev = "core.compaction.floor",
                stream_h = hex_short(stream_id),
                subject_h = hex_short(&device),
                seq = target,
                n_ops = n,
                "a device's prefix was folded below its acknowledged floor"
            );
        }
        Ok((raised, removed, compactor))
    }
}
