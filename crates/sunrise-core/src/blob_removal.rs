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
//! attachments of one blob keep it until both are gone.
//!
//! The op that removed it is the winner of a `deleted` register: for each
//! attachment the earlier of its own and its task's, and for the blob the
//! latest of those. The 30 days belong to that op. Deleted, restored and
//! deleted again is another op, and so another 30 days, whether or not this
//! device looked in between.
//!
//! # Who decides that the 30 days are over
//!
//! The relay, because it has one clock and hears from every device.
//!
//! | When | On the relay | Here |
//! |---|---|---|
//! | a pass finds the blob removed | `DELETE /blobs/{id}` marks it, naming the op, and the 30 days run | a queued upload is withheld |
//! | they are over | the same request again confirms it, once every device in use has been heard from since they ended | the chunks and every row about them go, once the relay says it still holds the file, or has let it go for this removal |
//! | an hour later | a maintenance pass deletes the ciphertext | |
//!
//! Two clocks have to agree before anything goes: the relay counts from the
//! first request, and this device sends the second only once the 30 days are
//! over by its own clock as well ([`Removal::is_over`]). A deletion made
//! offline reaches the relay late, so the request also says how long the file
//! has been gone. That is not taken from the deletion's timestamp, which a
//! wrong clock wrote. It is time this device *witnessed*: what passed between
//! one look and the next, of which at most a day counts
//! ([`MAX_WITNESSED_MS`]), so that a clock set years ahead adds a day and no
//! more, and [`CLOCK_MARGIN_MS`] takes that day off again.
//!
//! Nothing is erased while this device may be behind: the restore could be the
//! next op to arrive. So a pass runs only in a session that is `Live`. The one
//! exception is a vault no other device has ever joined, which may never have a
//! session at all. It erases at launch, on witnessed time alone.
//!
//! # When it comes back
//!
//! A restore has an op too, and each is taken to the relay once
//! (`sunrise_sync::Transport::blob_restore`), by every device that learns of it. That does
//! not depend on this device having seen the removal: one that was away gets
//! the deletion and the restore together, and may hold the only copy left.
//! When the relay no longer has the file, a device that still holds the chunks
//! uploads them again. One that does not marks it lost, which turns the
//! Download button's answer from "try again later" into
//! [`crate::AttachError::Erased`], and keeps asking, in case another does.

use std::collections::{BTreeMap, HashMap};

use rusqlite::{params, Connection, OptionalExtension, Row};
use sunrise_domain::Attachment;
use sunrise_storage::BlobStore;
use sunrise_sync::{BlobRemoval, BlobRestored, RemovedBlob, RemovingOp, SyncState};

use crate::blob_cache::BlobRef;
use crate::blob_upload::queue_upload;
use crate::bytes::{hex_short, to16};
use crate::core::{Core, CoreError};
use crate::engine::read_attachment;

mod settle;
pub(crate) use settle::settle_removals;

const HOUR_MS: i64 = 60 * 60 * 1_000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// How long a removed file is kept, here and on the relay.
pub(crate) const REMOVED_FILE_KEPT_MS: i64 = 30 * DAY_MS;

/// The most time one look at a removed blob can add to what this device has
/// witnessed, however long ago its clock says the last one was.
const MAX_WITNESSED_MS: i64 = DAY_MS;

/// Taken off witnessed time wherever something is erased on the strength of
/// it: what one jump of the clock can have added.
const CLOCK_MARGIN_MS: i64 = MAX_WITNESSED_MS;

/// How often witnessed time is written down.
const LOOK_EVERY_MS: i64 = HOUR_MS;

/// How long until the relay is asked again about a removal it has not
/// confirmed although its 30 days are over: a device it waits for has not
/// been heard from.
const CONFIRM_EVERY_MS: i64 = 6 * HOUR_MS;

/// How long until the relay is asked again about a blob it refused to answer
/// for, as one that does not know the request does.
const REFUSED_REMOVAL_EVERY_MS: i64 = DAY_MS;
const REFUSED_RETURN_EVERY_MS: i64 = HOUR_MS;

/// How long until a lost file is asked for again.
const LOST_EVERY_MS: i64 = DAY_MS;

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

/// Every blob every attachment names, as `n`, beside its task as `t` and the
/// winning writes of the two `deleted` registers as `ra` and `rt`.
const NAMED_FROM: &str = "FROM (
        SELECT id, blob_id AS blob, deleted, parent_kind, parent_id FROM attachments
        UNION ALL
        SELECT id, thumbnail_blob_id, deleted, parent_kind, parent_id FROM attachments
        WHERE thumbnail_blob_id IS NOT NULL) n
    LEFT JOIN tasks t ON n.parent_kind = 'task' AND t.id = n.parent_id
    LEFT JOIN merge_registers ra ON ra.entity_id = n.id AND ra.field = 'deleted'
    LEFT JOIN merge_registers rt ON rt.entity_id = t.id AND rt.field = 'deleted'";

/// The columns [`Stamp::read`] reads, of the register `r`.
fn stamp_sql(r: &str) -> String {
    format!("{r}.hlc_ms, {r}.hlc_logical, {r}.device, {r}.seq, {r}.stream")
}

/// When an op was made, and which one it is, in the order ops win in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Stamp {
    hlc_ms: i64,
    logical: i64,
    device: [u8; 16],
    seq: u64,
    stream: [u8; 16],
}

impl Stamp {
    /// The five columns from `at`, or `None` where the join found no row.
    fn read(r: &Row<'_>, at: usize) -> rusqlite::Result<Option<Self>> {
        let id = |i: usize| -> rusqlite::Result<Option<[u8; 16]>> {
            Ok(r.get::<_, Option<Vec<u8>>>(i)?.and_then(|b| to16(&b)))
        };
        let (Some(hlc_ms), Some(logical), Some(device), Some(seq), Some(stream)) = (
            r.get::<_, Option<i64>>(at)?,
            r.get::<_, Option<i64>>(at + 1)?,
            id(at + 2)?,
            r.get::<_, Option<i64>>(at + 3)?,
            id(at + 4)?,
        ) else {
            return Ok(None);
        };
        Ok(Some(Self {
            hlc_ms,
            logical,
            device,
            seq: u64::try_from(seq).unwrap_or(0),
            stream,
        }))
    }

    const fn op(&self) -> RemovingOp {
        RemovingOp {
            stream_id: self.stream,
            device_id: self.device,
            seq: self.seq,
        }
    }
}

/// The op in the columns `stream_id, device_id, seq` from `at`.
fn read_op(r: &Row<'_>, at: usize) -> rusqlite::Result<Option<RemovingOp>> {
    let id = |i: usize| -> rusqlite::Result<Option<[u8; 16]>> {
        Ok(r.get::<_, Option<Vec<u8>>>(i)?.and_then(|b| to16(&b)))
    };
    let (stream, device, seq) = (id(at)?, id(at + 1)?, r.get::<_, Option<i64>>(at + 2)?);
    Ok(stream
        .zip(device)
        .zip(seq)
        .map(|((stream_id, device_id), seq)| RemovingOp {
            stream_id,
            device_id,
            seq: u64::try_from(seq).unwrap_or(0),
        }))
}

/// A removed blob this device has a record of.
#[derive(Debug, Clone)]
struct Removal {
    blob_id: [u8; 16],
    relay_id: Option<[u8; 16]>,
    removed_by: Option<RemovingOp>,
    removed_at_ms: i64,
    /// How long this device has witnessed it to be removed.
    kept_ms: i64,
}

impl Removal {
    /// Whether the 30 days are over as far as this device can tell: since the
    /// deletion by its own clock, or in time it witnessed.
    const fn is_over(&self, now_ms: i64) -> bool {
        now_ms.saturating_sub(self.removed_at_ms) >= REMOVED_FILE_KEPT_MS
            || self.kept_ms >= REMOVED_FILE_KEPT_MS + CLOCK_MARGIN_MS
    }

    /// The blob as the relay is asked to let it go, or `None` where it cannot
    /// be: a blob from before uploads existed has no name there, and a register
    /// a snapshot carried without its op names none.
    fn request(&self, now_ms: i64) -> Option<([u8; 16], RemovedBlob)> {
        Some((
            self.relay_id?,
            RemovedBlob {
                removed_by: self.removed_by?,
                removed_for_ms: u64::try_from(self.kept_ms - CLOCK_MARGIN_MS).unwrap_or(0),
                period_over: self.is_over(now_ms),
            },
        ))
    }
}

/// A blob that is live after an op brought it back, which the relay has not
/// been told of.
#[derive(Debug, Clone)]
struct Return {
    blob_id: [u8; 16],
    relay_id: Option<[u8; 16]>,
    /// The newest op that did, where one can be named.
    brought_back_by: Option<RemovingOp>,
}

impl Core {
    fn wall_ms(&self) -> i64 {
        i64::try_from(self.now_ms()).unwrap_or(i64::MAX)
    }

    /// Whether `blob_id` is named by attachments and by no live one.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn blob_is_removed(&self, blob_id: &[u8; 16]) -> Result<bool, CoreError> {
        Ok(is_removed(self.db().conn(), blob_id)?)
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

    /// Record every removed blob with the op that removed it, starting the 30
    /// days of each whose op is new, and add the time since the last look to
    /// the others'.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn note_removed_blobs(&self) -> Result<(), CoreError> {
        let now_ms = self.wall_ms();
        let mut db = self.db();
        let removed = removed_blobs(db.conn())?;
        let recorded = recorded_ops(db.conn())?;
        let mut fresh = Vec::new();
        for (blob_id, (attachment, by)) in removed {
            if recorded.get(&blob_id).copied() == Some(by.as_ref().map(Stamp::op)) {
                continue;
            }
            let att = read_attachment(db.conn(), &attachment)?;
            fresh.extend(att.and_then(|a| named_blob(&a, &blob_id)).map(|b| (b, by)));
        }
        db.with_tx(|tx| {
            for (blob, by) in &fresh {
                let op = by.as_ref().map(Stamp::op);
                tx.execute(
                    "INSERT OR REPLACE INTO blob_removals
                     (blob_id, attachment_id, relay_id, stream_id, device_id, seq,
                      removed_at_ms, looked_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        &blob.blob_id[..],
                        &blob.attachment.bytes()[..],
                        relay_name(blob).as_ref().map(|id| &id[..]),
                        op.as_ref().map(|op| &op.stream_id[..]),
                        op.as_ref().map(|op| &op.device_id[..]),
                        op.map(|op| i64::try_from(op.seq).unwrap_or(i64::MAX)),
                        by.map_or(now_ms, |s| s.hlc_ms),
                        now_ms,
                    ],
                )?;
            }
            tx.execute(
                &format!(
                    "UPDATE blob_removals
                     SET kept_ms = kept_ms + MIN(MAX(?1 - looked_at_ms, 0), ?2),
                         looked_at_ms = ?1
                     WHERE lost_at_ms IS NULL AND NOT (collected AND erased_at_ms IS NOT NULL)
                       AND NOT (?1 - looked_at_ms BETWEEN 0 AND ?3)
                       AND {}",
                    removed_sql("blob_id")
                ),
                params![now_ms, MAX_WITNESSED_MS, LOOK_EVERY_MS - 1],
            )?;
            Ok(())
        })?;
        Ok(())
    }

    /// The removed blobs there is something to do about now: those to ask the
    /// relay about, and those it cannot be asked about whose time is up.
    ///
    /// For the latter this device may hold the only copy, and no relay hears
    /// from the others. So it waits another 30 days, for one that is away and
    /// may be bringing the file back.
    fn removals_due(&self) -> Result<Vec<Removal>, CoreError> {
        let now_ms = self.wall_ms();
        let due = self.removals_where(
            "NOT (r.collected AND r.erased_at_ms IS NOT NULL)
             AND (r.asked_at_ms IS NULL
                  OR NOT (?1 - r.asked_at_ms BETWEEN 0 AND r.ask_after_ms - 1))",
            params![now_ms],
        )?;
        Ok(due
            .into_iter()
            .filter(|r| {
                r.request(now_ms).is_some()
                    || r.kept_ms >= 2 * REMOVED_FILE_KEPT_MS + CLOCK_MARGIN_MS
            })
            .collect())
    }

    /// The recorded removals of blobs that are still removed, where
    /// `condition` holds of the row `r`.
    fn removals_where(
        &self,
        condition: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<Removal>, CoreError> {
        let db = self.db();
        let mut stmt = db.conn().prepare(&format!(
            "SELECT r.blob_id, r.relay_id, r.stream_id, r.device_id, r.seq,
                    r.removed_at_ms, r.kept_ms
             FROM blob_removals r
             WHERE r.lost_at_ms IS NULL AND {condition} AND {}
             ORDER BY r.removed_at_ms, r.blob_id",
            removed_sql("r.blob_id")
        ))?;
        let rows = stmt
            .query_map(params, |r| {
                let relay_id = r.get::<_, Option<Vec<u8>>>(1)?.and_then(|b| to16(&b));
                let removed_by = read_op(r, 2)?;
                let (removed_at_ms, kept_ms) = (r.get(5)?, r.get(6)?);
                Ok(to16(&r.get::<_, Vec<u8>>(0)?).map(|blob_id| Removal {
                    blob_id,
                    relay_id,
                    removed_by,
                    removed_at_ms,
                    kept_ms,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows.into_iter().flatten().collect())
    }

    /// Whether `removal` still says what the vault does, in a session that has
    /// everything there is to have.
    fn still_removed(&self, removal: &Removal) -> Result<bool, CoreError> {
        Ok(self.sync_state() == SyncState::Live && is_current(self.db().conn(), removal)?)
    }

    /// The relay's answer to a request about `removal`: when to ask next, and
    /// this device's own copy, which goes once the 30 days are over by both
    /// clocks and the relay has the file or had it.
    fn note_relay_removal(&self, removal: &Removal, answer: &BlobRemoval) -> Result<(), CoreError> {
        let now_ms = self.wall_ms();
        let store = self.blob_store()?;
        let mut db = self.db();
        // The wait for the answer let ops in, and one of them may have been
        // the restore. The lock is held until the bytes are gone, so that none
        // can come in between either.
        if !is_current(db.conn(), removal)? {
            return Ok(());
        }
        let over = answer.period_ends_in_ms == 0;
        let ask_after_ms = if over {
            CONFIRM_EVERY_MS
        } else {
            i64::try_from(answer.period_ends_in_ms)
                .unwrap_or(i64::MAX)
                .min(REMOVED_FILE_KEPT_MS)
        };
        db.conn().execute(
            "UPDATE blob_removals SET asked_at_ms = ?2, ask_after_ms = ?3, collected = ?4
             WHERE blob_id = ?1",
            params![&removal.blob_id[..], now_ms, ask_after_ms, answer.collected],
        )?;
        if over && removal.is_over(now_ms) && (answer.held || answer.collected) {
            erase(&mut db, &store, &removal.blob_id, now_ms)?;
        }
        Ok(())
    }

    /// The relay would not answer for `removal`; it is asked again later.
    fn put_removal_off(&self, removal: &Removal) -> Result<(), CoreError> {
        self.db().conn().execute(
            "UPDATE blob_removals SET asked_at_ms = ?2, ask_after_ms = ?3 WHERE blob_id = ?1",
            params![
                &removal.blob_id[..],
                self.wall_ms(),
                REFUSED_REMOVAL_EVERY_MS
            ],
        )?;
        Ok(())
    }

    /// Erase this device's copy of a removed blob, if it still is one.
    fn erase_if_removed(&self, removal: &Removal) -> Result<(), CoreError> {
        let now_ms = self.wall_ms();
        let store = self.blob_store()?;
        let mut db = self.db();
        if is_current(db.conn(), removal)? {
            erase(&mut db, &store, &removal.blob_id, now_ms)?;
        }
        Ok(())
    }

    /// The part of the erasure a vault with one device does for itself, at
    /// launch, whether or not it ever syncs.
    ///
    /// A vault that has synced leaves a file its relay does not have to a
    /// session: a second device recovered from a phrase is not known here
    /// until then, and this is the only copy there is.
    ///
    /// # Errors
    /// Storage or blob store failures.
    pub(crate) fn erase_removed_blobs_alone(&self) -> Result<(), CoreError> {
        self.note_removed_blobs()?;
        let me = self.device_id();
        let (others, synced): (bool, bool) = self.db().conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM devices WHERE device_id <> ?),
                    EXISTS (SELECT 1 FROM outbox WHERE acked_at_ms IS NOT NULL)
                    OR EXISTS (SELECT 1 FROM compaction_floor)",
            params![&me[..]],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if others {
            return Ok(());
        }
        if !synced {
            for back in self.returns_due()? {
                self.settle_return(&back, None)?;
            }
        }
        let due = self.removals_where(
            "r.erased_at_ms IS NULL AND r.kept_ms >= ?1
             AND (?2 OR NOT EXISTS (SELECT 1 FROM blob_uploads u WHERE u.blob_id = r.blob_id))",
            params![REMOVED_FILE_KEPT_MS + CLOCK_MARGIN_MS, !synced],
        )?;
        for removal in due {
            self.erase_if_removed(&removal)?;
        }
        Ok(())
    }

    /// The live blobs to ask the relay for: brought back by an op it has not
    /// been told of, recorded here as removed, or lost.
    fn returns_due(&self) -> Result<Vec<Return>, CoreError> {
        let now_ms = self.wall_ms();
        let db = self.db();
        let conn = db.conn();
        let mut due = Vec::new();
        for (blob_id, (attachment, by)) in returned_blobs(conn)? {
            let by = by.as_ref().map(Stamp::op);
            let (removal_open, lost): (bool, bool) = conn
                .query_row(
                    "SELECT lost_at_ms IS NULL, lost_at_ms IS NOT NULL
                     FROM blob_removals WHERE blob_id = ?",
                    params![&blob_id[..]],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
                .unwrap_or_default();
            let last: Option<(Option<RemovingOp>, bool, i64)> = conn
                .query_row(
                    "SELECT stream_id, device_id, seq, settled, asked_at_ms
                     FROM blob_returns WHERE blob_id = ?",
                    params![&blob_id[..]],
                    |r| Ok((read_op(r, 0)?, r.get(3)?, r.get(4)?)),
                )
                .optional()?;
            let wanted = match last {
                Some((op, settled, asked_at_ms)) if op == by => {
                    let waited = |ms: i64| !(0..ms).contains(&(now_ms - asked_at_ms));
                    if settled {
                        removal_open || (lost && waited(LOST_EVERY_MS))
                    } else {
                        waited(REFUSED_RETURN_EVERY_MS)
                    }
                }
                _ => by.is_some() || removal_open,
            };
            if !wanted {
                continue;
            }
            let att = read_attachment(conn, &attachment)?;
            due.extend(att.and_then(|a| named_blob(&a, &blob_id)).map(|b| Return {
                blob_id,
                relay_id: relay_name(&b),
                brought_back_by: by,
            }));
        }
        Ok(due)
    }

    /// `back` is live, and the relay answered for it or, where it has no name
    /// there or there is no relay, was not asked: upload what it lacks, or say
    /// that nobody has it.
    fn settle_return(&self, back: &Return, answer: Option<BlobRestored>) -> Result<(), CoreError> {
        let now_ms = self.wall_ms();
        let store = self.blob_store()?;
        let mut db = self.db();
        // Removed again while the relay was asked: the next pass sees to it.
        let Some((att, blob)) = live_blob(db.conn(), &back.blob_id)? else {
            return Ok(());
        };
        let here = store.has_all(&blob.blob_id, blob.chunk_count)?;
        let erased_here: bool = db.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM blob_removals WHERE blob_id = ?
                            AND (erased_at_ms IS NOT NULL OR collected))",
            params![&back.blob_id[..]],
            |r| r.get(0),
        )?;
        let held = answer.is_some_and(|a| a.held);
        // Neither here nor there, after it was let go: gone. Without that last
        // part it is an upload another device has not finished.
        let lost = !held && !here && (erased_here || answer.is_some_and(|a| a.erased));
        db.with_tx(|tx| {
            if here && answer.is_some_and(|a| !a.held) {
                let hash = if blob.is_thumbnail {
                    att.thumbnail_ciphertext_hash.unwrap_or_default()
                } else {
                    att.ciphertext_hash
                };
                queue_upload(tx, att.parent, &blob, &hash, now_ms)?;
            }
            tx.execute(
                "DELETE FROM blob_removals WHERE blob_id = ?1 AND NOT (?2 AND lost_at_ms IS NOT NULL)",
                params![&back.blob_id[..], lost],
            )?;
            if lost {
                tx.execute(
                    "INSERT OR IGNORE INTO blob_removals
                     (blob_id, attachment_id, removed_at_ms, lost_at_ms) VALUES (?1, ?2, ?3, ?3)",
                    params![&back.blob_id[..], &att.id.bytes()[..], now_ms],
                )?;
            }
            note_return(tx, back, true, now_ms)
        })?;
        drop(db);
        if lost {
            tracing::warn!(
                ev = "core.attachment.lost",
                blob_h = hex_short(&back.blob_id),
                "a removed attachment was restored after its bytes had been erased"
            );
        }
        Ok(())
    }

    /// The relay would not answer for `back`; it is asked again later.
    fn put_return_off(&self, back: &Return) -> Result<(), CoreError> {
        note_return(self.db().conn(), back, false, self.wall_ms())?;
        Ok(())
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

/// Record that the relay was asked for `back`, and whether it answered.
fn note_return(
    conn: &Connection,
    back: &Return,
    settled: bool,
    now_ms: i64,
) -> rusqlite::Result<()> {
    let op = back.brought_back_by.as_ref();
    conn.execute(
        "INSERT OR REPLACE INTO blob_returns
         (blob_id, stream_id, device_id, seq, settled, asked_at_ms) VALUES (?, ?, ?, ?, ?, ?)",
        params![
            &back.blob_id[..],
            op.map(|op| &op.stream_id[..]),
            op.map(|op| &op.device_id[..]),
            op.map(|op| i64::try_from(op.seq).unwrap_or(i64::MAX)),
            settled,
            now_ms,
        ],
    )?;
    Ok(())
}

fn is_removed(conn: &Connection, blob_id: &[u8; 16]) -> rusqlite::Result<bool> {
    conn.query_row(
        &format!("SELECT {}", removed_sql("?1")),
        params![&blob_id[..]],
        |r| r.get(0),
    )
}

/// Whether `removal`'s blob is still removed, by the op it was removed by when
/// `removal` was read.
fn is_current(conn: &Connection, removal: &Removal) -> rusqlite::Result<bool> {
    if !is_removed(conn, &removal.blob_id)? {
        return Ok(false);
    }
    let by = removed_blob(conn, &removal.blob_id)?.and_then(|(_, by)| by);
    Ok(by.as_ref().map(Stamp::op) == removal.removed_by)
}

/// A blob's attachment, and the op that decided its fate.
type Decided = ([u8; 16], Option<Stamp>);

/// Every removed blob, with the op that removed it.
fn removed_blobs(conn: &Connection) -> rusqlite::Result<BTreeMap<[u8; 16], Decided>> {
    removed_blobs_where(conn, "1", params![])
}

fn removed_blob(conn: &Connection, blob_id: &[u8; 16]) -> rusqlite::Result<Option<Decided>> {
    Ok(removed_blobs_where(conn, "n.blob = ?1", params![&blob_id[..]])?.remove(blob_id))
}

fn removed_blobs_where(
    conn: &Connection,
    condition: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<BTreeMap<[u8; 16], Decided>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT n.blob, n.id, n.deleted, COALESCE(t.deleted, 0), {}, {} {NAMED_FROM}
         WHERE (n.deleted = 1 OR t.deleted = 1) AND {condition} AND NOT {}",
        stamp_sql("ra"),
        stamp_sql("rt"),
        live_sql("n.blob")
    ))?;
    let mut rows = stmt.query(params)?;
    let mut out = BTreeMap::new();
    while let Some(r) = rows.next()? {
        let own = Stamp::read(r, 4)?.filter(|_| r.get(2).unwrap_or(false));
        let task = Stamp::read(r, 9)?.filter(|_| r.get(3).unwrap_or(false));
        // Whichever came first removed it; the other changed nothing.
        let by = [own, task].into_iter().flatten().min();
        keep_latest(&mut out, r, by)?;
    }
    Ok(out)
}

/// Every live blob an op may have brought back, with the newest op that did: a
/// restore of an attachment or its task, or the creation of a second attachment
/// of the same blob. Those recorded as removed are here whether or not such an
/// op can be named.
fn returned_blobs(conn: &Connection) -> rusqlite::Result<BTreeMap<[u8; 16], Decided>> {
    // A `deleted` register the entity's creation wrote brought nothing back.
    let restored = |r: &str, e: &str| {
        format!(
            "{r}.seq IS NOT NULL AND NOT ({r}.device IS {e}.create_device
              AND {r}.seq IS {e}.create_seq AND {r}.stream IS {e}.create_stream)"
        )
    };
    let (own, task) = (restored("ra", "ea"), restored("rt", "et"));
    let shared = "(EXISTS (SELECT 1 FROM attachments o WHERE o.blob_id = n.blob AND o.id <> n.id)
        OR EXISTS (SELECT 1 FROM attachments o
                   WHERE o.thumbnail_blob_id = n.blob AND o.id <> n.id))";
    let mut stmt = conn.prepare(&format!(
        "SELECT n.blob, n.id, {own}, {task}, {}, {}, {shared},
                ea.create_hlc_ms, ea.create_hlc_logical, ea.create_device, ea.create_seq,
                ea.create_stream
         {NAMED_FROM}
         LEFT JOIN merge_entities ea ON ea.entity_id = n.id
         LEFT JOIN merge_entities et ON et.entity_id = t.id
         WHERE n.deleted = 0 AND COALESCE(t.deleted, 0) = 0
           AND (({own}) OR ({task}) OR {shared}
                OR EXISTS (SELECT 1 FROM blob_removals r WHERE r.blob_id = n.blob))",
        stamp_sql("ra"),
        stamp_sql("rt"),
    ))?;
    let mut rows = stmt.query([])?;
    let mut out = BTreeMap::new();
    while let Some(r) = rows.next()? {
        let own = Stamp::read(r, 4)?.filter(|_| r.get(2).unwrap_or(false));
        let task = Stamp::read(r, 9)?.filter(|_| r.get(3).unwrap_or(false));
        let made = Stamp::read(r, 15)?.filter(|_| r.get(14).unwrap_or(false));
        let by = [own, task, made].into_iter().flatten().max();
        keep_latest(&mut out, r, by)?;
    }
    Ok(out)
}

/// Fold one row of `(blob, attachment, …)` decided by `by` into `out`, which
/// keeps the latest op of each blob.
fn keep_latest(
    out: &mut BTreeMap<[u8; 16], Decided>,
    r: &Row<'_>,
    by: Option<Stamp>,
) -> rusqlite::Result<()> {
    let blob = to16(&r.get::<_, Vec<u8>>(0)?);
    let attachment = to16(&r.get::<_, Vec<u8>>(1)?);
    if let Some((blob, attachment)) = blob.zip(attachment) {
        let kept = out.entry(blob).or_insert((attachment, by));
        if by > kept.1 {
            *kept = (attachment, by);
        }
    }
    Ok(())
}

/// The op each recorded removal is counted from. A lost blob's is as good as
/// none: removed again, it starts over.
fn recorded_ops(conn: &Connection) -> rusqlite::Result<HashMap<[u8; 16], Option<RemovingOp>>> {
    let mut stmt = conn.prepare(
        "SELECT blob_id, stream_id, device_id, seq FROM blob_removals WHERE lost_at_ms IS NULL",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok(to16(&r.get::<_, Vec<u8>>(0)?).zip(Some(read_op(r, 1)?)))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.into_iter().flatten().collect())
}

/// Delete this device's copy of a removed blob: its chunks, and every row
/// about them but the removal itself.
fn erase(
    db: &mut sunrise_storage::Db,
    store: &BlobStore,
    blob_id: &[u8; 16],
    now_ms: i64,
) -> Result<(), CoreError> {
    // The chunks first: a crash between the two is a removal still due, and a
    // second pass over chunks that are gone changes nothing.
    store.delete_all(blob_id)?;
    db.with_tx(|tx| {
        for sql in [
            "DELETE FROM blob_uploads WHERE blob_id = ?1",
            "DELETE FROM blob_fetches WHERE blob_id = ?1",
            "DELETE FROM blob_cache WHERE blob_id = ?1",
        ] {
            tx.execute(sql, params![&blob_id[..]])?;
        }
        tx.execute(
            "UPDATE blob_removals SET erased_at_ms = ?2
             WHERE blob_id = ?1 AND erased_at_ms IS NULL",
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

/// The live attachment that names `blob_id`, and the blob as it names it.
fn live_blob(
    conn: &Connection,
    blob_id: &[u8; 16],
) -> Result<Option<(Attachment, BlobRef)>, CoreError> {
    let raw: Option<Vec<u8>> = conn
        .query_row(
            &format!(
                "SELECT a.id {LIVE_FROM} AND (a.blob_id = ?1 OR a.thumbnail_blob_id = ?1) LIMIT 1"
            ),
            params![&blob_id[..]],
            |r| r.get(0),
        )
        .optional()?;
    let Some(id) = raw.as_deref().and_then(to16) else {
        return Ok(None);
    };
    Ok(read_attachment(conn, &id)?.and_then(|att| named_blob(&att, blob_id).map(|b| (att, b))))
}

/// `blob_id` as `att` names it.
fn named_blob(att: &Attachment, blob_id: &[u8; 16]) -> Option<BlobRef> {
    if att.blob_id == *blob_id {
        Some(BlobRef::original(att))
    } else {
        BlobRef::thumbnail(att)
    }
}

/// What the relay knows `blob` by. One sealed before uploads existed was never
/// given a name.
fn relay_name(blob: &BlobRef) -> Option<[u8; 16]> {
    (blob.relay_id != [0u8; 16]).then_some(blob.relay_id)
}

#[cfg(test)]
mod tests;
