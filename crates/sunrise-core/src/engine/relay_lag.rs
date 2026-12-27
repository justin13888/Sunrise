//! What a relay lost of what this vault knows it had (ADR-0086).
//!
//! A relay restored from a backup is missing its newest ops, and says so of
//! nothing: it reports no gap, since it does not know of one. It does say how
//! far its log of each device reaches ([`sunrise_sync::RelayHeads`]), and this
//! vault knows better in two ways:
//!
//! - an op of this device's that the relay acknowledged, or sent here, was
//!   there. It is queued again, as if it had never been acknowledged;
//! - an op of another device's came from the relay, so it was there too. It is
//!   that device's to send again. Where it cannot, and for this device's own
//!   ops whose rows were folded away, the stream's snapshot record carries what
//!   they did ([`RelayLag::lost`]).
//!
//! A head is the highest `seq` the relay has of a device, so an op it lost
//! below one it has is not found here.

use std::collections::HashMap;

use rusqlite::params;
use sunrise_storage::{Db, Outbox};

use super::compaction::{floor_seq, reach_row, Reach};
use super::ids::i64_of;
use super::{Engine, EngineError};
use crate::bytes::to16;

/// What the relay lacks of one stream.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RelayLag {
    /// How many of this device's own ops were queued again.
    pub(crate) requeued: u64,
    /// How far, by device, this vault holds what only a snapshot record can
    /// bring back from here.
    pub(crate) lost: Reach,
}

impl Engine {
    /// Compare `heads`, how far the relay's log of `stream_id` reaches by
    /// device, with what this vault holds, and queue again each op of this
    /// device's that the relay had and has not.
    ///
    /// The queue is the vault's own, so a session that ends before they are
    /// sent leaves them for the next one, whatever the heads say by then.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn relay_lag(
        &self,
        db: &mut Db,
        stream_id: &[u8; 16],
        heads: &HashMap<[u8; 16], u64>,
    ) -> Result<RelayLag, EngineError> {
        let me = self.keychain.device_id();
        let head = |device: &[u8; 16]| heads.get(device).copied().unwrap_or(0);
        let own: Vec<(Vec<u8>, u64)> = {
            let mut stmt = db.conn().prepare(
                "SELECT o.op_id, o.received_at FROM ops o
                   LEFT JOIN outbox b ON b.op_id = o.op_id
                 WHERE o.stream_id = ?1 AND o.device_id = ?2 AND o.seq > ?3
                   AND (b.op_id IS NULL OR b.acked_at_ms IS NOT NULL)
                 ORDER BY o.seq",
            )?;
            let rows = stmt
                .query_map(params![&stream_id[..], &me[..], i64_of(head(&me))], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
            rows.collect::<Result<_, _>>()?
        };
        let own: Vec<_> = own
            .iter()
            .filter_map(|(id, at_ms)| Some((to16(id)?, *at_ms)))
            .collect();
        if !own.is_empty() {
            db.with_tx(|tx| {
                for (op_id, at_ms) in &own {
                    Outbox::requeue(tx, op_id, stream_id, *at_ms)
                        .map_err(|_| rusqlite::Error::ExecuteReturnedResults)?;
                }
                Ok(())
            })?;
        }

        let mut lost: Reach = {
            // A cursor also stands over folded ops, and the log also has ops
            // above a gap.
            let mut stmt = db.conn().prepare(
                "SELECT device_id, MAX(seq) FROM (
                    SELECT device_id, last_applied_seq AS seq FROM sync_cursors
                     WHERE stream_id = ?1
                    UNION ALL
                    SELECT device_id, seq FROM ops WHERE stream_id = ?1
                 ) WHERE device_id <> ?2 GROUP BY device_id",
            )?;
            let rows = stmt.query_map(params![&stream_id[..], &me[..]], reach_row)?;
            rows.filter_map(Result::transpose)
                .collect::<Result<_, _>>()?
        };
        lost.insert(me, floor_seq(db.conn(), stream_id, &me)?);
        lost.retain(|device, seq| *seq > head(device));
        Ok(RelayLag {
            requeued: own.len() as u64,
            lost,
        })
    }
}
