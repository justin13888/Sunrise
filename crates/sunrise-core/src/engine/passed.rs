//! Gaps in a device's log that nothing can fill any more (ADR-0086 §9).
//!
//! No record is written above a gap, since no frontier states what is held then.
//! Some gaps never close: a device whose restore could not read what it replaced
//! never signed the places it skipped, and an op the relay lost is gone with the
//! device that wrote it. So once the op above a gap has been here for longer than
//! the relay keeps an op ([`CompactionPolicy::pass_gap_after_ms`]), the prefix
//! goes on past it.
//!
//! The chain root there folds the ops held here, and the gap adds nothing to it.
//! Two replicas that hold the same ops around a gap have the same root. One that
//! holds an op of the gap has another, and so the two see a fork: each side is
//! then added to the pinned record (ADR-0084), and no edit is dropped for lack of
//! a frontier that states it.
//!
//! # A record that lacks what a reader holds
//!
//! That works where both hold the op above the gap. A device that was away may
//! hold an op of the gap and nothing above it. The others' record then reaches
//! further than that device, and no root says that it lacks the op. So a reader
//! compares: where a record claims a place it holds, and lacks what was written
//! there ([`lacking`]), it takes the place and not the root ([`own_root`]).
//!
//! # What is kept of a gap
//!
//! A row of `chain_expected` for each: `seq` is the end of the prefix below, and
//! `named_by` the op above, whose row compaction keeps for it. No op hashes to what
//! stands in `op_hash`, [`HOLE`], [`LEAP`] or [`CLOSED`]. An op that comes from inside a gap is
//! applied all the same ([`is_inside`]), which the floor would otherwise forbid, and
//! the device then adds it to the pin ([`note_late`]). A hole counts as an op that is
//! missing until an op has come for each place in it, or until its device's own record
//! is joined ([`settle_by_writer`]): that device knows what it wrote. A leap counts as
//! skipped.
//!
//! # Whose clock
//!
//! The wait counts from when this vault got the op, by its own clock. That clock may
//! be set forward, so another device has to have written something stamped after the
//! wait as well. Where none did, as in an account with one device left, the wait is
//! twice as long. A clock wrong by more than that makes a device pass too early. It
//! loses nothing by that: what comes later is still applied. An op that came while the
//! clock was ahead counts from when it is right again ([`received_by_now`]).
//!
//! # Who made a key
//!
//! `core-v0.2.0` says only by earlier ops whom it sent a key it made and whom it had
//! removed. So a [`HOLE`] in the vault-meta log of such a device goes on counting there as
//! something not heard ([`crate::keychain`]), and so it does for how far a relay is told
//! that a device's log was read ([`super::standing`]).

use std::collections::{BTreeMap, BTreeSet};

use ciborium::value::Value;
use rusqlite::{params, OptionalExtension, Transaction};
use sunrise_crypto::{chain_root_step, decode_envelope};

use super::chain::{fold_chain, held_op_hash, root_at, settle_below_floor};
use super::compaction::{compactable_kinds, raise_floor, CompactionPolicy, Floor};
use super::ids::i64_of;
use super::leap::leapt;
use super::merge::unstated_writers;
use super::oplog::upsert_sync_cursor;
use super::snapshot::{cursor, Entry, PinMemory, MAX_PLACE};
use crate::bytes::hex_short;

/// The `op_hash` of a gap in which something may be missing.
pub(super) const HOLE: [u8; 32] = [0; 32];
/// The `op_hash` of a gap whose device never signed the places in it
/// ([`super::leap`]).
pub(super) const LEAP: [u8; 32] = [0xff; 32];
/// The `op_hash` of a gap that was a [`HOLE`], and in which nothing is missing any
/// more.
const CLOSED: [u8; 32] = [0xfe; 32];

/// SQL for "`hash` is not of a passed gap".
pub(super) fn is_op(hash: &str) -> String {
    format!("({hash} <> zeroblob(32) AND {})", may_lack(hash))
}

/// SQL for "`hash` names an op, or is of a passed gap in which one may be missing".
pub(super) fn may_lack(hash: &str) -> String {
    format!(
        "hex({hash}) NOT IN ('{}', '{}')",
        "FF".repeat(32),
        "FE".repeat(32)
    )
}

/// Whether `hash` stands for a passed gap.
pub(super) const fn is_mark(hash: &[u8; 32]) -> bool {
    matches!(*hash, HOLE | LEAP | CLOSED)
}

/// SQL for "`hash` is of a passed leap".
pub(super) fn is_leap(hash: &str) -> String {
    format!("hex({hash}) = '{}'", "FF".repeat(32))
}

fn u64_of(n: i64) -> u64 {
    u64::try_from(n).unwrap_or(0)
}

/// Raise the prefix of each device of `stream_id` past every gap whose upper end
/// has been held for `policy.pass_gap_after_ms`. Returns how many it passed.
pub(super) fn pass_old_gaps(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    me: &[u8; 16],
    policy: &CompactionPolicy,
    now_ms: u64,
) -> rusqlite::Result<u64> {
    let gapped: Vec<Vec<u8>> = {
        let mut stmt = tx.prepare(
            "SELECT DISTINCT o.device_id FROM ops o
               LEFT JOIN sync_cursors c
                 ON c.stream_id = o.stream_id AND c.device_id = o.device_id
              WHERE o.stream_id = ?1 AND o.seq > COALESCE(c.last_applied_seq, 0)
              ORDER BY o.device_id",
        )?;
        let rows = stmt.query_map([&stream_id[..]], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut passed = 0;
    let heard_ms = if gapped.is_empty() {
        0
    } else {
        last_word(tx, me)?
    };
    let wait_ms = policy.pass_gap_after_ms;
    for device in gapped {
        let Ok(device) = <[u8; 16]>::try_from(device.as_slice()) else {
            continue;
        };
        while pass_one(tx, stream_id, &device, (wait_ms, heard_ms), now_ms)? {
            passed += 1;
        }
    }
    Ok(passed)
}

/// Raise the prefix of `device` past the first gap above it, if that is old
/// enough. An op of the gap that waits here for a key holds it up: it is dropped
/// after a time of its own ([`super::deferred`]).
fn pass_one(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    device: &[u8; 16],
    (wait_ms, heard_ms): (u64, u64),
    now_ms: u64,
) -> rusqlite::Result<bool> {
    let held = cursor(tx, stream_id, device)?;
    let above: Option<(i64, i64, Vec<u8>, Vec<u8>)> = tx
        .query_row(
            "SELECT seq, received_at, op_id, envelope FROM ops
              WHERE stream_id = ?1 AND device_id = ?2 AND seq > ?3 AND seq <= ?4
              ORDER BY seq LIMIT 1",
            params![&stream_id[..], &device[..], i64_of(held), i64_of(MAX_PLACE)],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()?;
    let Some((seq, received_ms, op_id, envelope)) = above else {
        return Ok(false);
    };
    let Ok(env) = decode_envelope(&envelope) else {
        return Ok(false);
    };
    let seq = u64_of(seq);
    let received_ms =
        received_by_now(tx, &op_id, u64_of(received_ms), env.hlc.physical_ms, now_ms)?;
    let due_ms = received_ms.saturating_add(wait_ms);
    if now_ms < due_ms
        || (heard_ms < due_ms && now_ms < due_ms.saturating_add(wait_ms))
        || waits_for_key(tx, stream_id, device, held, seq)?
    {
        return Ok(false);
    }
    // A prefix from before migration 0034 may not have its root yet.
    fold_chain(tx, stream_id, device, held, now_ms)?;
    let (Some(below), Some(op_hash)) = (
        root_at(tx, stream_id, device, held)?,
        held_op_hash(tx, stream_id, device, seq)?,
    ) else {
        return Ok(false);
    };
    let floor = Floor {
        seq,
        op_hash,
        root: chain_root_step(&below, &op_hash),
        hlc: env.hlc,
    };
    note_gap(tx, stream_id, device, held, seq, &op_id)?;
    if !raise_floor(tx, stream_id, device, &floor)? {
        return Ok(false);
    }
    settle_below_floor(tx, stream_id, device, &floor, now_ms)?;
    upsert_sync_cursor(tx, stream_id, device, now_ms)?;
    tracing::warn!(
        ev = "core.chain.gap_passed",
        stream_h = hex_short(stream_id),
        subject_h = hex_short(device),
        seq,
        n_ops = seq - held - 1,
        "nothing can fill a gap in a device's log any more; its prefix goes on past it"
    );
    Ok(true)
}

/// When the op came, for one that this clock says is still to come: the clock was
/// ahead then, and the wait would be longer by as much. It counts from now, which is
/// kept. A clock that is behind now does not take it back to before the op was written.
fn received_by_now(
    tx: &Transaction<'_>,
    op_id: &[u8],
    received_ms: u64,
    written_ms: u64,
    now_ms: u64,
) -> rusqlite::Result<u64> {
    let known_ms = received_ms.min(now_ms.max(written_ms));
    if known_ms < received_ms {
        tx.execute(
            "UPDATE ops SET received_at = ?2 WHERE op_id = ?1",
            params![op_id, i64_of(known_ms)],
        )?;
    }
    Ok(known_ms)
}

/// The newest stamp of anything another device than `me` wrote, in any stream.
fn last_word(tx: &Transaction<'_>, me: &[u8; 16]) -> rusqlite::Result<u64> {
    let at: Option<i64> = tx.query_row(
        "SELECT MAX(t) FROM (
            SELECT o.ts_ms AS t FROM sync_cursors c
              JOIN ops o ON o.stream_id = c.stream_id AND o.device_id = c.device_id
                        AND o.seq = c.last_applied_seq
             WHERE c.device_id <> ?1
            UNION ALL
            SELECT recorded_at_ms FROM peer_frontiers WHERE peer_device_id <> ?1)",
        [&me[..]],
        |r| r.get(0),
    )?;
    Ok(at.map_or(0, u64_of))
}

/// Keep that the places of `device` between `from` and `to`, where `above` is, were
/// passed.
fn note_gap(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    device: &[u8; 16],
    from: u64,
    to: u64,
    above: &[u8],
) -> rusqlite::Result<()> {
    // Only what nothing says an op is missing from is a leap.
    let named: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM chain_expected
                         WHERE stream_id = ?1 AND device_id = ?2 AND seq > ?3 AND seq < ?4)",
        params![&stream_id[..], &device[..], i64_of(from), i64_of(to)],
        |r| r.get(0),
    )?;
    let kind = if !named && leapt(tx, stream_id, device, from, to)? {
        LEAP
    } else {
        HOLE
    };
    tx.execute(
        "INSERT OR IGNORE INTO chain_expected (stream_id, device_id, seq, op_hash, named_by)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![&stream_id[..], &device[..], i64_of(from), &kind[..], above],
    )?;
    Ok(())
}

/// Whether `seq` of `device` is a place in a gap this replica passed.
pub(super) fn is_inside(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    device: &[u8; 16],
    seq: u64,
) -> rusqlite::Result<bool> {
    tx.query_row(
        &format!(
            "SELECT EXISTS (SELECT 1 FROM chain_expected e JOIN ops o ON o.op_id = e.named_by
                             WHERE e.stream_id = ?1 AND e.device_id = ?2 AND NOT {}
                               AND e.seq < ?3 AND o.seq > ?3)",
            is_op("e.op_hash")
        ),
        params![&stream_id[..], &device[..], i64_of(seq)],
        |r| r.get(0),
    )
}

/// An op from inside a passed gap came after all. The chain of `device` held here
/// does not say so, and one that has it in place has another root: that is a fork,
/// and this device's side of it is in no record yet.
pub(super) fn note_late(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    device: &[u8; 16],
    seq: u64,
) -> rusqlite::Result<()> {
    // It is about to be logged. With it the gap may have an op at every place.
    tx.execute(
        "UPDATE chain_expected SET op_hash = ?4
          WHERE stream_id = ?1 AND device_id = ?2 AND seq < ?3 AND op_hash = zeroblob(32)
            AND (SELECT o.seq FROM ops o WHERE o.op_id = named_by) - seq - 2 =
                (SELECT COUNT(*) FROM ops o
                  WHERE o.stream_id = ?1 AND o.device_id = ?2 AND o.seq <> ?3
                    AND o.seq > chain_expected.seq
                    AND o.seq < (SELECT a.seq FROM ops a WHERE a.op_id = named_by))",
        params![&stream_id[..], &device[..], i64_of(seq), &CLOSED[..]],
    )?;
    PinMemory::change(tx, stream_id, |pin| {
        pin.forked.insert(*device);
        pin.added.remove(device);
        pin.next_look_ms = 0;
    })
}

/// A record lacks what this replica holds of `device` below the place it states: the
/// pin has to get what is held here, also where this device added its side of that log
/// before. A record that goes on lacking it is one of a build that adds nothing, so
/// there is an end to it.
pub(super) fn note_lacking(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    device: &[u8; 16],
) -> rusqlite::Result<()> {
    PinMemory::change(tx, stream_id, |pin| {
        pin.forked.insert(*device);
        if pin.adds < PinMemory::MAX_ADDS {
            pin.added.remove(device);
        }
    })
}

/// A record that `writer` signed says of its own log that it goes through `seq`,
/// and was joined: nothing is missing below, whatever gaps are there.
pub(super) fn settle_by_writer(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    writer: &[u8; 16],
    seq: u64,
) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE chain_expected SET op_hash = ?4
          WHERE stream_id = ?1 AND device_id = ?2 AND seq < ?3 AND op_hash = zeroblob(32)",
        params![&stream_id[..], &writer[..], i64_of(seq), &CLOSED[..]],
    )?;
    Ok(())
}

/// A record states `e`, further than the prefix held here. Where its root is what
/// the ops held here give, its writer had nothing of the gaps between either: they
/// were passed, and are passed here with it.
pub(super) fn note_passed_by(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    e: &Entry,
    now_ms: u64,
) -> rusqlite::Result<()> {
    let held = cursor(tx, stream_id, &e.device)?;
    if held >= e.floor.seq {
        return Ok(());
    }
    fold_chain(tx, stream_id, &e.device, held, now_ms)?;
    let Some(mut root) = root_at(tx, stream_id, &e.device, held)? else {
        return Ok(());
    };
    let above: Vec<(i64, Vec<u8>)> = {
        let mut stmt = tx.prepare(
            "SELECT seq, op_id FROM ops
              WHERE stream_id = ?1 AND device_id = ?2 AND seq > ?3 AND seq <= ?4 ORDER BY seq",
        )?;
        let key = params![
            &stream_id[..],
            &e.device[..],
            i64_of(held),
            i64_of(e.floor.seq)
        ];
        let rows = stmt.query_map(key, |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let (mut at, mut gaps) = (held, Vec::new());
    for (seq, op_id) in &above {
        let seq = u64_of(*seq);
        let Some(hash) = held_op_hash(tx, stream_id, &e.device, seq)? else {
            return Ok(());
        };
        root = chain_root_step(&root, &hash);
        if seq > at + 1 {
            gaps.push((at, seq, op_id));
        }
        at = seq;
    }
    if at == e.floor.seq && root == e.floor.root {
        for (from, to, op_id) in gaps {
            note_gap(tx, stream_id, &e.device, from, to, op_id)?;
        }
    }
    Ok(())
}

/// Whether an op of `device` between `from` and `to` is here and cannot be opened
/// yet.
fn waits_for_key(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    device: &[u8; 16],
    from: u64,
    to: u64,
) -> rusqlite::Result<bool> {
    let mut stmt = tx.prepare("SELECT envelope FROM deferred_ops WHERE stream_id = ?1")?;
    let mut rows = stmt.query([&stream_id[..]])?;
    while let Some(r) = rows.next()? {
        let waits = decode_envelope(&r.get::<_, Vec<u8>>(0)?)
            .is_ok_and(|env| env.device_id == *device && env.seq > from && env.seq < to);
        if waits {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What a record carries, opened.
#[derive(Clone, Copy)]
pub(super) struct Body<'a> {
    pub(super) doc_state: &'a Value,
    pub(super) retained: &'a [Vec<u8>],
}

/// The devices of `entries` whose place in the record goes past the prefix held
/// here, though the record lacks something this replica holds of that device from
/// below the place: what `body` has was joined already, and is not all there is.
///
/// Such a record was written by a replica that never had those ops, and passed
/// the gap they left, or by one that lies.
pub(super) fn lacking(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    entries: &[Entry],
    body: Body<'_>,
) -> rusqlite::Result<BTreeSet<[u8; 16]>> {
    let mut claimed = BTreeMap::new();
    for e in entries {
        let held = cursor(tx, stream_id, &e.device)?;
        // Where nothing is held there is nothing to lack, and where all of it is,
        // the roots say.
        if held > 0 && held < e.floor.seq {
            claimed.insert(e.device, e.floor.seq);
        }
    }
    if claimed.is_empty() {
        return Ok(BTreeSet::new());
    }
    let mut lacking = unstated_writers(tx, stream_id, body.doc_state, &claimed)?;
    // What is no item of the stream is in a record as the op itself.
    let kinds: Vec<String> = compactable_kinds()
        .iter()
        .map(|k| format!("'{k}'"))
        .collect();
    let mut carried = tx.prepare(&format!(
        "SELECT envelope FROM ops
          WHERE stream_id = ?1 AND device_id = ?2 AND seq <= ?3 AND inner_kind NOT IN ({})",
        kinds.join(", ")
    ))?;
    for (device, seq) in &claimed {
        let mut rows = carried.query(params![&stream_id[..], &device[..], i64_of(*seq)])?;
        while let Some(r) = rows.next()? {
            let envelope: Vec<u8> = r.get(0)?;
            if !body.retained.contains(&envelope) {
                lacking.insert(*device);
                break;
            }
        }
    }
    Ok(lacking)
}

/// The floor for a device that [`lacking`] names, at the place `e` states: the
/// root folds what the record states on top of what is held here, so that no
/// replica that holds less has the same, and the two see the fork.
pub(super) fn own_root(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    e: &Entry,
    now_ms: u64,
) -> rusqlite::Result<Floor> {
    let held = cursor(tx, stream_id, &e.device)?;
    fold_chain(tx, stream_id, &e.device, held, now_ms)?;
    let root = root_at(tx, stream_id, &e.device, held)?
        .map_or(e.floor.root, |held| chain_root_step(&held, &e.floor.root));
    Ok(Floor { root, ..e.floor })
}
