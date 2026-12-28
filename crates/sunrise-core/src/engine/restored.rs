//! The first open after a restore: never sign a second op at a position this
//! device has used (ADR-0079).
//!
//! A restore puts an older copy in the vault's place. Its log ends before ops
//! this device signed later, so [`Engine::next_seq_tx`] would hand their
//! positions out again. A replica keeps the first op it holds at a position
//! and never applies another, so an edit signed there is lost on every peer,
//! and the peers' op at that position is lost here.
//!
//! The open takes two things from the file the restore replaced, in order:
//!
//! 1. [`Engine::raise_own_seq_floors`], before anything here can sign: the
//!    highest `seq` it used in each stream, kept in `own_seq_floor`, and the
//!    Stream keys it held.
//! 2. [`Engine::replay_replaced`]: its ops, through the ordinary receive
//!    path, which verifies each one again. They fill the positions under the
//!    floors, so the device's chain is whole, and nothing written after the
//!    copy was taken is lost.
//!
//! A vault that never synced is left as the restore made it: nobody else
//! holds a position, and going back is what was asked for. That takes the
//! replaced file to say so. One that cannot be read may have synced after the
//! copy was taken, whatever the copy shows.

use std::path::PathBuf;

use rusqlite::{params, OptionalExtension as _, Transaction};
use sunrise_storage::backup::replaced::{ever_synced, ReplacedOp, ReplacedVault};
use sunrise_storage::{Db, DbError, Outbox};

use super::compaction::floor_seq;
use super::ids::i64_of;
use super::{Engine, EngineError};
use crate::bytes::to16;

/// How far above every `seq` the restored log knows this device goes on when
/// the replaced file cannot be read. The positions skipped stay a gap in the
/// device's chain unless the relay still has their ops, which costs peers a
/// longer catch-up; signing one twice would cost an edit.
pub(super) const UNREADABLE_LEAP: u64 = 1 << 20;

/// The `own_seq_floor` row for every stream.
const EVERY_STREAM: &[u8] = &[];

/// The highest `seq` a restore must not hand out again in `stream_id`.
pub(super) fn own_floor(tx: &Transaction<'_>, stream_id: &[u8; 16]) -> rusqlite::Result<u64> {
    let seq: i64 = tx.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM own_seq_floor WHERE stream_id IN (?1, ?2)",
        params![&stream_id[..], EVERY_STREAM],
        |r| r.get(0),
    )?;
    Ok(u64::try_from(seq).unwrap_or(0))
}

fn raise(tx: &Transaction<'_>, stream: &[u8], seq: u64) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO own_seq_floor (stream_id, seq) VALUES (?1, ?2)
         ON CONFLICT(stream_id) DO UPDATE SET seq = MAX(seq, excluded.seq)",
        params![stream, i64_of(seq)],
    )?;
    Ok(())
}

impl Engine {
    /// Raise the floors from the files in `replaced`, take the Stream keys
    /// they hold, and return the ones to replay. Nothing in this vault may be signed before it returns.
    ///
    /// # Errors
    /// Storage failures in this vault. A replaced file that cannot be read
    /// is not one: the device leaps past anything it can have used.
    pub(crate) fn raise_own_seq_floors(
        &self,
        db: &mut Db,
        replaced: &[PathBuf],
    ) -> Result<Vec<ReplacedVault>, EngineError> {
        let me = self.keychain.device_id();
        let mut to_replay = Vec::new();
        for path in replaced {
            let read = self.keychain.open_replaced(path).and_then(|vault| {
                let synced = vault.ever_synced(&me)?;
                let seqs = vault.own_seqs(&me)?;
                Ok((vault, synced, seqs))
            });
            match read {
                Ok((vault, synced, seqs)) => {
                    if !synced && !ever_synced(db.conn(), &me)? {
                        continue;
                    }
                    let mut keys = Vec::new();
                    if let Err(e) = vault.for_each_stream_key(|key| keys.push(key)) {
                        cut_short(&e);
                    }
                    db.with_tx(|tx| {
                        for (stream, seq) in &seqs {
                            raise(tx, stream, *seq)?;
                        }
                        self.keychain.absorb_replaced_keys(tx, &keys)
                    })?;
                    to_replay.push(vault);
                }
                Err(e) => {
                    tracing::warn!(
                        ev = "core.restore.replaced_unreadable",
                        cause = %e,
                        "the vault a restore replaced cannot be read; this device skips ahead"
                    );
                    db.with_tx(|tx| {
                        let top: i64 = tx.query_row(
                            "SELECT MAX(
                               (SELECT COALESCE(MAX(seq), 0) FROM ops WHERE device_id = ?1),
                               (SELECT COALESCE(MAX(seq), 0) FROM compaction_floor
                                WHERE device_id = ?1),
                               (SELECT COALESCE(MAX(seq), 0) FROM own_seq_floor))",
                            [&me[..]],
                            |r| r.get(0),
                        )?;
                        let top = u64::try_from(top).unwrap_or(0);
                        raise(tx, EVERY_STREAM, top.saturating_add(UNREADABLE_LEAP))
                    })?;
                }
            }
        }
        Ok(to_replay)
    }

    /// Apply every op `vault` holds and this one does not, and queue again
    /// what the relay had not acknowledged. Returns how many it applied.
    ///
    /// Safe to repeat: an op already here is not applied again, but is still
    /// queued if the file shows it unacknowledged, because the try before may
    /// have ended between the two. An op this vault
    /// refuses is logged and passed over, as a delivery would be.
    ///
    /// # Errors
    /// Storage failures in this vault, after which the caller tries again at
    /// the next open.
    pub(crate) fn replay_replaced(
        &self,
        db: &mut Db,
        vault: &ReplacedVault,
    ) -> Result<u64, EngineError> {
        let me = self.keychain.device_id();
        let (mut applied, mut refused) = (0_u64, 0_u64);
        let mut failed = None;
        let read = vault.for_each_op(|op| match self.replay_one(db, &me, &op) {
            Ok(new) => {
                applied += u64::from(new);
                true
            }
            Err(e @ (EngineError::Storage(_) | EngineError::Sqlite(_) | EngineError::OpLog(_))) => {
                failed = Some(e);
                false
            }
            Err(_) => {
                refused += 1;
                true
            }
        });
        if let Some(e) = failed {
            return Err(e);
        }
        if let Err(e) = &read {
            // The floors already hold every seq the file used, and what it no
            // longer yields is the relay's to send.
            cut_short(e);
        }
        self.drain_openable(db)?;
        db.with_tx(|tx| {
            vault
                .copy_pending_uploads(tx)
                .map_err(|_| rusqlite::Error::ExecuteReturnedResults)
        })
        .unwrap_or_else(|e| {
            tracing::warn!(
                ev = "core.restore.uploads_not_carried",
                cause = %e,
                "attachments still waiting to upload could not be queued again"
            );
        });
        tracing::info!(
            ev = "core.restore.replayed",
            n_ops = applied,
            n_dropped = refused,
            "applied what was written after the restored copy was taken"
        );
        Ok(applied)
    }

    fn replay_one(&self, db: &mut Db, me: &[u8; 16], op: &ReplacedOp) -> Result<bool, EngineError> {
        if requeue_held(db, me, op)?
            || floor_seq(db.conn(), &op.stream_id, &op.device_id)? >= op.seq
        {
            return Ok(false);
        }
        self.apply_remote_all(db, &op.envelope)?;
        requeue_held(db, me, op)
    }
}

/// Whether the log holds an op at `op`'s position. If it does, and the
/// relay never acknowledged `op`, it goes in the outbox, which ignores one
/// it already has.
fn requeue_held(db: &mut Db, me: &[u8; 16], op: &ReplacedOp) -> Result<bool, EngineError> {
    let held: Option<Vec<u8>> = db
        .conn()
        .query_row(
            "SELECT op_id FROM ops WHERE stream_id = ?1 AND device_id = ?2 AND seq = ?3",
            params![&op.stream_id[..], &op.device_id[..], i64_of(op.seq)],
            |r| r.get(0),
        )
        .optional()?;
    let Some(op_id) = held else {
        return Ok(false);
    };
    if let (Some(since), true, Some(op_id)) =
        (op.unacked_since_ms, op.device_id == *me, to16(&op_id))
    {
        db.with_tx(|tx| {
            Outbox::enqueue(tx, &op_id, &op.stream_id, since)
                .map_err(|_| rusqlite::Error::ExecuteReturnedResults)
        })?;
    }
    Ok(true)
}

/// The replaced file is damaged part way through.
fn cut_short(cause: &DbError) {
    tracing::warn!(
        ev = "core.restore.replay_cut_short",
        cause = %cause,
        "the vault a restore replaced could not be read to its end"
    );
}
