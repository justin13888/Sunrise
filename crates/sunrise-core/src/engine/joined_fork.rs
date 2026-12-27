//! How much of the other side of a fork this replica has (#1595).
//!
//! A fork is two chains of one device ([`super::snapshot`]). This replica holds
//! the ops of one, and gets what the other wrote by joining a record of it
//! ([`super::Engine::join_fork`]). Until then an edit it has never seen, such as
//! the restore of a removed file, may be on the other side.
//!
//! What a join brought is kept as one more row of `chain_divergence`, under the
//! peer id [`JOINED`]: the last place the record states of the other chain, with
//! the other chain's root there. Evidence of the fork at a place no further on is
//! accounted for. The two chains keep apart from there for good, since a root
//! covers all below it, so each later digest disagrees too. Where the ops after
//! the joined place are the ones held here, the join still accounts for all of
//! it, and the place moves up ([`follow`]).
//!
//! It errs towards a side that is missing. A record that states a longer chain
//! than this replica holds does not say whose it is, so it joins nothing here.
//! Nor are three histories of one device told apart from two.

use rusqlite::{params, OptionalExtension, Transaction};
use sunrise_crypto::chain_root_step;

use super::chain::{held_op_hash, root_at};
use super::ids::i64_of;
use crate::bytes::to32;

/// The `peer_device_id` of the row that says how far the other side was
/// joined. No device has this id.
const JOINED: [u8; 16] = [0; 16];

/// SQL for "`peer` is an expression naming a device, and not [`JOINED`]".
pub(super) fn is_peer(peer: &str) -> String {
    format!("{peer} <> zeroblob(16)")
}

/// SQL for a query of the streams in which a device has two histories as far as
/// this replica knows, and may have edits in the one it does not hold.
pub(crate) const UNJOINED_STREAMS: &str = "
    SELECT f.stream_id FROM (
        SELECT stream_id, device_id, seq FROM fork_evidence
        UNION ALL SELECT stream_id, device_id, seq FROM chain_divergence) f
    WHERE NOT EXISTS (
        SELECT 1 FROM chain_divergence j
        WHERE j.stream_id = f.stream_id AND j.device_id = f.device_id
          AND j.peer_device_id = zeroblob(16) AND j.seq >= f.seq)";

/// Record that the state of the other chain of `device` in `stream_id` was
/// joined through `seq`, where that chain's root is `root`.
pub(super) fn note_joined(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    device: &[u8; 16],
    seq: u64,
    root: &[u8; 32],
    now_ms: u64,
) -> rusqlite::Result<()> {
    let Some(held) = root_at(tx, stream_id, device, seq)? else {
        return Ok(());
    };
    tx.execute(
        "INSERT INTO chain_divergence
           (stream_id, device_id, peer_device_id, seq, peer_root, held_root, recorded_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(stream_id, device_id, peer_device_id) DO UPDATE SET
           seq = excluded.seq, peer_root = excluded.peer_root,
           held_root = excluded.held_root, recorded_at_ms = excluded.recorded_at_ms
         WHERE excluded.seq > seq",
        params![
            &stream_id[..],
            &device[..],
            &JOINED[..],
            i64_of(seq),
            &root[..],
            &held[..],
            i64_of(now_ms),
        ],
    )?;
    // Digests that came before the record may state no more than it does.
    let stated: Vec<(i64, Vec<u8>)> = {
        let mut stmt = tx.prepare(
            "SELECT seq, peer_root FROM chain_divergence
             WHERE stream_id = ?1 AND device_id = ?2 AND peer_device_id <> ?3 AND seq > ?4
             ORDER BY seq",
        )?;
        let rows = stmt.query_map(
            params![&stream_id[..], &device[..], &JOINED[..], i64_of(seq)],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (seq, root) in stated {
        if let (Ok(seq), Some(root)) = (u64::try_from(seq), to32(&root)) {
            follow(tx, stream_id, device, seq, &root)?;
        }
    }
    Ok(())
}

/// A peer states `root` for `device` at `seq`, which is not this replica's own.
/// Where the other chain was joined and goes on from there with the ops held
/// here, all of it through `seq` is accounted for, and is recorded so.
///
/// Compaction keeps an op for as long as a device has not acknowledged it, and
/// the digest that acknowledges one comes here first. Where an op is gone all
/// the same, nothing moves, and the next joined record says it again.
pub(super) fn follow(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    device: &[u8; 16],
    seq: u64,
    root: &[u8; 32],
) -> rusqlite::Result<()> {
    let joined: Option<(i64, Vec<u8>)> = tx
        .query_row(
            "SELECT seq, peer_root FROM chain_divergence
             WHERE stream_id = ?1 AND device_id = ?2 AND peer_device_id = ?3",
            params![&stream_id[..], &device[..], &JOINED[..]],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((from, mut at)) =
        joined.and_then(|(seq, root)| Some((u64::try_from(seq).ok()?, to32(&root)?)))
    else {
        return Ok(());
    };
    for n in from + 1..=seq {
        let Some(hash) = held_op_hash(tx, stream_id, device, n)? else {
            return Ok(());
        };
        at = chain_root_step(&at, &hash);
    }
    if seq > from && at == *root {
        tx.execute(
            "UPDATE chain_divergence SET seq = ?4, peer_root = ?5
             WHERE stream_id = ?1 AND device_id = ?2 AND peer_device_id = ?3",
            params![
                &stream_id[..],
                &device[..],
                &JOINED[..],
                i64_of(seq),
                &root[..]
            ],
        )?;
    }
    Ok(())
}
