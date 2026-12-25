//! Erasing the file nobody names any more: 30 days after its attachment or its
//! task was deleted, here and on the relay.
//!
//! # What counts as removed
//!
//! A blob is *live* while any attachment that is not deleted, on a task that is
//! not deleted, names it as its original or its thumbnail, and *removed* once
//! attachments name it and none of them is live. It is a query over the
//! projection and not an event, so it does not matter which device deleted
//! what, in which order the ops arrived, or whether this device was there: two
//! attachments of one blob keep it until both are gone, and a deletion undone
//! before anybody looked was never one.
//!
//! Restoring the attachment or its task inside the 30 days therefore needs
//! nothing but this device noticing that the blob is live again.
//!
//! # What happens to a removed blob
//!
//! | When | Here | On the relay |
//! |---|---|---|
//! | at once | a queued upload is withheld, a running one stops at its next chunk | nothing |
//! | 30 days after this device first saw it removed | the chunks and every row about them go | `DELETE /blobs/{id}`, naming the op that removed it |
//! | the relay's own grace period later, once every device has acknowledged that op | | the ciphertext is reclaimed |
//!
//! The 30 days run from when *this device* saw the removal, not from when it
//! was made. A device that was away for a year learns of a deletion the day it
//! comes back, and its user has as long to take it back as anyone had.
//!
//! Nothing is erased while this device may be behind: the restore could be the
//! next op to arrive. So a pass runs only in a session that is `Live`. The one
//! exception is a vault no other device has ever joined, where there is nobody
//! else to hear from, and which may never have a session at all.
//!
//! # When it comes back late
//!
//! Another device may have asked the relay to delete a blob this one never
//! did, so a blob seen live again after being removed is always asked for back
//! ([`Transport::blob_restore`]). When the relay no longer has it, a device
//! that still holds the chunks uploads them again. When none are here either,
//! the file is gone and is marked lost, which is what turns the Download button's
//! answer from "try again later" into [`crate::AttachError::Erased`].

use rusqlite::{params, Connection, OptionalExtension};
use sunrise_domain::Attachment;
use sunrise_sync::{RemovingOp, SyncState, Transport, TransportError};

use crate::blob_cache::BlobRef;
use crate::blob_upload::queue_upload;
use crate::bytes::{hex_short, to16};
use crate::core::{Core, CoreError};
use crate::engine::read_attachment;

/// How long a removed file is kept, here and on the relay, from when this
/// device saw it removed.
pub(crate) const REMOVED_FILE_KEPT_MS: i64 = 30 * 24 * 60 * 60 * 1_000;

/// The live attachment rows, as `a`. An attachment whose task has not arrived
/// yet is live: ops merge in any order.
const LIVE_FROM: &str = "FROM attachments a
    LEFT JOIN tasks t ON a.parent_kind = 'task' AND t.id = a.parent_id
    WHERE a.deleted = 0 AND COALESCE(t.deleted, 0) = 0";

/// SQL for "`blob` is an expression naming a live blob".
pub(crate) fn live_sql(blob: &str) -> String {
    format!(
        "(EXISTS (SELECT 1 {LIVE_FROM} AND a.blob_id = {blob})
          OR EXISTS (SELECT 1 {LIVE_FROM} AND a.thumbnail_blob_id = {blob}))"
    )
}

/// SQL for "`blob` is an expression naming a blob some attachment names and no
/// live one does". False for a blob no attachment names yet: a row carried
/// over from a replaced vault waits for its op.
pub(crate) fn removed_sql(blob: &str) -> String {
    format!(
        "((EXISTS (SELECT 1 FROM attachments a WHERE a.blob_id = {blob})
           OR EXISTS (SELECT 1 FROM attachments a WHERE a.thumbnail_blob_id = {blob}))
          AND NOT {})",
        live_sql(blob)
    )
}

/// A removed blob this device has a record of.
#[derive(Debug, Clone)]
struct Removal {
    blob_id: [u8; 16],
    relay_id: Option<[u8; 16]>,
    removed_by: Option<RemovingOp>,
    relay_deleted: bool,
    erased: bool,
}

impl Core {
    /// Whether `blob_id` is named by attachments and by no live one.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn blob_is_removed(&self, blob_id: &[u8; 16]) -> Result<bool, CoreError> {
        Ok(self.db().conn().query_row(
            &format!("SELECT {}", removed_sql("?1")),
            params![&blob_id[..]],
            |r| r.get(0),
        )?)
    }

    /// Whether the bytes of `blob_id` were erased everywhere this device can
    /// ask before the attachment came back.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn blob_is_lost(&self, blob_id: &[u8; 16]) -> Result<bool, CoreError> {
        Ok(self.db().conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM blob_removals
                            WHERE blob_id = ? AND lost_at_ms IS NOT NULL)",
            params![&blob_id[..]],
            |r| r.get(0),
        )?)
    }

    /// Start the 30 days of every blob removed since the last look.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn note_removed_blobs(&self) -> Result<(), CoreError> {
        let now_ms = i64::try_from(self.now_ms()).unwrap_or(i64::MAX);
        let mut db = self.db();
        let ids = {
            let conn = db.conn();
            let mut stmt = conn.prepare(
                "SELECT a.id FROM attachments a
                 LEFT JOIN tasks t ON a.parent_kind = 'task' AND t.id = a.parent_id
                 WHERE (a.deleted = 1 OR t.deleted = 1)
                   AND (NOT EXISTS (SELECT 1 FROM blob_removals r
                                    WHERE r.blob_id = a.blob_id AND r.lost_at_ms IS NULL)
                        OR (a.thumbnail_blob_id IS NOT NULL
                            AND NOT EXISTS (SELECT 1 FROM blob_removals r
                                            WHERE r.blob_id = a.thumbnail_blob_id
                                              AND r.lost_at_ms IS NULL)))",
            )?;
            let ids = stmt
                .query_map([], |r| r.get::<_, Vec<u8>>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            ids
        };
        if ids.is_empty() {
            return Ok(());
        }
        let mut removed = Vec::with_capacity(ids.len());
        for id in ids.iter().filter_map(|raw| to16(raw)) {
            removed.extend(read_attachment(db.conn(), &id)?);
        }
        db.with_tx(|tx| {
            for att in &removed {
                let removed_by = removing_op(tx, att)?;
                for blob in std::iter::once(BlobRef::original(att)).chain(BlobRef::thumbnail(att)) {
                    note_removed(tx, &blob, removed_by, now_ms)?;
                }
            }
            Ok(())
        })?;
        Ok(())
    }

    /// The removed blobs whose 30 days are over and that something still holds.
    fn removals_due(&self) -> Result<Vec<Removal>, CoreError> {
        let now_ms = i64::try_from(self.now_ms()).unwrap_or(i64::MAX);
        self.removals_where(
            &format!(
                "r.lost_at_ms IS NULL AND ?1 - r.removed_at_ms >= ?2
                 AND (r.relay_deleted_at_ms IS NULL OR r.erased_at_ms IS NULL)
                 AND {}",
                removed_sql("r.blob_id")
            ),
            params![now_ms, REMOVED_FILE_KEPT_MS],
        )
    }

    /// The blobs recorded as removed that are live again.
    fn removals_undone(&self) -> Result<Vec<Removal>, CoreError> {
        self.removals_where(
            &format!("r.lost_at_ms IS NULL AND {}", live_sql("r.blob_id")),
            params![],
        )
    }

    fn removals_where(
        &self,
        condition: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<Removal>, CoreError> {
        let db = self.db();
        let mut stmt = db.conn().prepare(&format!(
            "SELECT r.blob_id, r.relay_id, r.stream_id, r.device_id, r.seq,
                    r.relay_deleted_at_ms IS NOT NULL, r.erased_at_ms IS NOT NULL
             FROM blob_removals r WHERE {condition}
             ORDER BY r.removed_at_ms, r.blob_id"
        ))?;
        let id = |raw: Option<Vec<u8>>| raw.and_then(|b| to16(&b));
        let rows = stmt
            .query_map(params, |r| {
                let op = (
                    id(r.get(2)?),
                    id(r.get(3)?),
                    r.get::<_, Option<i64>>(4)?
                        .and_then(|s| u64::try_from(s).ok()),
                );
                let relay_id = id(r.get(1)?);
                let (relay_deleted, erased) = (r.get(5)?, r.get(6)?);
                Ok(id(r.get(0)?).map(|blob_id| Removal {
                    blob_id,
                    relay_id,
                    removed_by: match op {
                        (Some(stream_id), Some(device_id), Some(seq)) => Some(RemovingOp {
                            stream_id,
                            device_id,
                            seq,
                        }),
                        _ => None,
                    },
                    relay_deleted,
                    erased,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows.into_iter().flatten().collect())
    }

    /// Delete this device's copy of a removed blob: its chunks, and every row
    /// about them but the removal itself.
    fn erase_removed_blob(&self, blob_id: &[u8; 16]) -> Result<(), CoreError> {
        let now_ms = i64::try_from(self.now_ms()).unwrap_or(i64::MAX);
        // The chunks first: a crash between the two is a removal still due,
        // and a second pass over chunks that are gone changes nothing.
        self.blob_store()?.delete_all(blob_id)?;
        let mut db = self.db();
        db.with_tx(|tx| {
            for sql in [
                "DELETE FROM blob_uploads WHERE blob_id = ?1",
                "DELETE FROM blob_fetches WHERE blob_id = ?1",
                "DELETE FROM blob_cache WHERE blob_id = ?1",
            ] {
                tx.execute(sql, params![&blob_id[..]])?;
            }
            tx.execute(
                "UPDATE blob_removals SET erased_at_ms = ?2 WHERE blob_id = ?1",
                params![&blob_id[..], now_ms],
            )?;
            Ok(())
        })?;
        tracing::info!(
            ev = "core.attachment.erased",
            blob_h = hex_short(blob_id),
            "a removed file's bytes were erased from this device"
        );
        Ok(())
    }

    /// The part of the erasure a vault with one device does for itself, at
    /// launch, whether or not it ever syncs.
    ///
    /// # Errors
    /// Storage or blob store failures.
    pub(crate) fn erase_removed_blobs_alone(&self) -> Result<(), CoreError> {
        self.note_removed_blobs()?;
        let me = self.device_id();
        let others: bool = self.db().conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM devices WHERE device_id <> ?)",
            params![&me[..]],
            |r| r.get(0),
        )?;
        if others {
            return Ok(());
        }
        for removal in self.removals_due()? {
            if !removal.erased {
                self.erase_removed_blob(&removal.blob_id)?;
            }
        }
        Ok(())
    }

    /// A blob that was removed is live again and the relay `holds` it or not:
    /// forget the removal, or say what is left to do about it.
    fn settle_undone_removal(&self, removal: &Removal, holds: bool) -> Result<(), CoreError> {
        let now_ms = i64::try_from(self.now_ms()).unwrap_or(i64::MAX);
        let blob_id = &removal.blob_id;
        let found = self.live_blob(blob_id)?;
        let here = match &found {
            Some((_, blob)) => self
                .blob_store()?
                .has_all(&blob.blob_id, blob.chunk_count)?,
            None => false,
        };
        let db = self.db();
        // Neither here nor there, after something was let go: gone. Without
        // that last part it is an upload another device has not finished.
        if !holds && !here && (removal.relay_deleted || removal.erased) {
            db.conn().execute(
                "UPDATE blob_removals SET lost_at_ms = ?2 WHERE blob_id = ?1",
                params![&blob_id[..], now_ms],
            )?;
            tracing::warn!(
                ev = "core.attachment.lost",
                blob_h = hex_short(blob_id),
                "a removed attachment was restored after its bytes had been erased"
            );
            return Ok(());
        }
        if let (false, true, Some((att, blob))) = (holds, here, &found) {
            let hash = if blob.is_thumbnail {
                att.thumbnail_ciphertext_hash.unwrap_or_default()
            } else {
                att.ciphertext_hash
            };
            queue_upload(db.conn(), att.parent, blob, &hash, now_ms)?;
        }
        db.conn().execute(
            "DELETE FROM blob_removals WHERE blob_id = ?",
            params![&blob_id[..]],
        )?;
        Ok(())
    }

    /// The live attachment that names `blob_id`, and the blob as it names it.
    fn live_blob(&self, blob_id: &[u8; 16]) -> Result<Option<(Attachment, BlobRef)>, CoreError> {
        let db = self.db();
        let raw: Option<Vec<u8>> = db
            .conn()
            .query_row(
                &format!(
                    "SELECT a.id {LIVE_FROM} AND (a.blob_id = ?1 OR a.thumbnail_blob_id = ?1)
                     LIMIT 1"
                ),
                params![&blob_id[..]],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = raw.as_deref().and_then(to16) else {
            return Ok(None);
        };
        let Some(att) = read_attachment(db.conn(), &id)? else {
            return Ok(None);
        };
        let blob = if att.blob_id == *blob_id {
            Some(BlobRef::original(&att))
        } else {
            BlobRef::thumbnail(&att)
        };
        Ok(blob.map(|b| (att, b)))
    }

    /// Forget that `blob_id` was lost: its bytes turned up.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn clear_lost_blob(&self, blob_id: &[u8; 16]) -> Result<(), CoreError> {
        self.db().conn().execute(
            "DELETE FROM blob_removals WHERE blob_id = ? AND lost_at_ms IS NOT NULL",
            params![&blob_id[..]],
        )?;
        Ok(())
    }
}

/// The op that deleted `att`, or its task where that is what removed it: the
/// winner of the `deleted` register.
fn removing_op(conn: &Connection, att: &Attachment) -> rusqlite::Result<Option<RemovingOp>> {
    let entity = if att.deleted { att.id } else { att.parent };
    let row = conn
        .query_row(
            "SELECT stream, device, seq FROM merge_registers
             WHERE entity_id = ? AND field = 'deleted'",
            params![&entity.bytes()[..]],
            |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, Vec<u8>>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()?;
    Ok(row.and_then(|(stream, device, seq)| {
        Some(RemovingOp {
            stream_id: to16(&stream)?,
            device_id: to16(&device)?,
            seq: u64::try_from(seq).ok()?,
        })
    }))
}

/// Record `blob` as removed at `now_ms`, unless a live attachment still names
/// it or it is recorded already. A blob that was lost and is removed again
/// starts over.
fn note_removed(
    conn: &Connection,
    blob: &BlobRef,
    by: Option<RemovingOp>,
    now_ms: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        &format!(
            "INSERT INTO blob_removals
             (blob_id, attachment_id, relay_id, stream_id, device_id, seq, removed_at_ms)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7 WHERE {}
             ON CONFLICT (blob_id) DO UPDATE SET
                 removed_at_ms = excluded.removed_at_ms, stream_id = excluded.stream_id,
                 device_id = excluded.device_id, seq = excluded.seq, lost_at_ms = NULL
             WHERE lost_at_ms IS NOT NULL",
            removed_sql("?1")
        ),
        params![
            &blob.blob_id[..],
            &blob.attachment.bytes()[..],
            (blob.relay_id != [0u8; 16]).then_some(&blob.relay_id[..]),
            by.as_ref().map(|op| &op.stream_id[..]),
            by.as_ref().map(|op| &op.device_id[..]),
            by.and_then(|op| i64::try_from(op.seq).ok()),
            now_ms,
        ],
    )?;
    Ok(())
}

/// Record what has been removed, ask back what was restored, and erase what
/// has waited its 30 days, here and on the relay.
///
/// Does nothing in a session that is not `Live`: see the module docs. Every
/// step is one the next pass repeats if this one was cut off after it.
/// `Err(())` means the transport has no blob API.
pub(crate) async fn settle_removals<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
) -> Result<(), ()> {
    if core.sync_state() != SyncState::Live {
        return Ok(());
    }
    let pass = async {
        core.note_removed_blobs()?;
        for removal in core.removals_undone()? {
            let holds = match removal.relay_id {
                Some(relay_id) => transport.blob_restore(&relay_id).await?,
                None => false,
            };
            core.settle_undone_removal(&removal, holds)?;
        }
        for removal in core.removals_due()? {
            // The wait for the relay's answer to the one before this let ops
            // in, and one of them may have been the restore.
            if core.sync_state() != SyncState::Live || !core.blob_is_removed(&removal.blob_id)? {
                continue;
            }
            if !removal.relay_deleted {
                delete_on_relay(core, transport, &removal).await?;
            }
            if !removal.erased {
                core.erase_removed_blob(&removal.blob_id)?;
            }
        }
        Ok::<_, SettleError>(())
    };
    match pass.await {
        Ok(()) => Ok(()),
        Err(SettleError::Transport(TransportError::Unsupported)) => Err(()),
        Err(e) => {
            tracing::warn!(
                ev = "sync.blob.erase_failed",
                err_code = "SYNC_NETWORK_UNAVAILABLE",
                err_kind = "transient",
                retryable = true,
                cause = %e,
                "a removed file could not be erased yet; the next pass tries again"
            );
            Ok(())
        }
    }
}

/// What stopped a pass over the removals.
#[derive(Debug, thiserror::Error)]
enum SettleError {
    #[error(transparent)]
    Transport(#[from] TransportError),
    #[error(transparent)]
    Core(#[from] CoreError),
}

/// Ask the relay to reclaim a removed blob, and record that it was asked. One
/// it does not hold is as deleted as it gets, and so is one it never knew: a
/// blob from before uploads existed has no name there.
async fn delete_on_relay<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    removal: &Removal,
) -> Result<(), SettleError> {
    if let (Some(relay_id), Some(op)) = (&removal.relay_id, &removal.removed_by) {
        transport.blob_delete(relay_id, op).await?;
    }
    let now_ms = i64::try_from(core.now_ms()).unwrap_or(i64::MAX);
    core.db()
        .conn()
        .execute(
            "UPDATE blob_removals SET relay_deleted_at_ms = ?2 WHERE blob_id = ?1",
            params![&removal.blob_id[..], now_ms],
        )
        .map_err(CoreError::from)?;
    tracing::info!(
        ev = "sync.blob.erase_requested",
        blob_h = hex_short(&removal.blob_id),
        "the relay was asked to reclaim a removed file"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
