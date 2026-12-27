//! Seeing that a blob was removed or came back, without reading every
//! attachment to find out.
//!
//! What was removed is a query over the projection (see the module above), and
//! asked of all of it that query grows with the vault. So the transaction that
//! folds an op which could change the answer names the blobs it could change it
//! for ([`note_change`]), and the next pass asks about those. The list is in
//! the database and leaves it with what was concluded, so neither a crash nor a
//! session that was cut off loses a deletion or a restore.
//!
//! A pass over a vault where nothing changed and nothing is due reads two rows
//! ([`Core::nothing_to_settle`]). One that has work holds the database lock for
//! [`AT_ONCE`] blobs at a time.

use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use sunrise_domain::Attachment;
use sunrise_storage::Db;
use sunrise_sync::RemovingOp;

use super::{
    forked_sql, keep_latest, live_blob, named_blob, read_op, relay_name, removed_blob, removed_sql,
    stamp_sql, Decided, Return, Stamp, AT_ONCE, HOUR_MS, LOOK_EVERY_MS, LOST_EVERY_MS,
    MAX_WITNESSED_MS, NAMED_FROM, REFUSED_RETURN_EVERY_MS,
};
use crate::blob_cache::BlobRef;
use crate::bytes::to16;
use crate::core::{Core, CoreError};
use crate::engine::read_attachment;

/// How often a device says that it has told of all it restored.
const TELL_EVERY_MS: i64 = 6 * HOUR_MS;

/// How long until it tries again with a relay that did not know the request.
const TELL_REFUSED_EVERY_MS: i64 = HOUR_MS;

/// What the passes of this process remember between them.
#[derive(Debug, Default)]
pub(crate) struct Live {
    /// Nothing is due between these two times, unless a blob is noted.
    quiet: Mutex<Option<(i64, i64)>>,
    /// Whether the last pass let nothing go because this device was behind.
    held_back: std::sync::atomic::AtomicBool,
    /// Nothing need be said between these two.
    told: Mutex<Option<(i64, i64)>>,
    /// The copies of files in Streams shared with this account need no look
    /// between these two.
    shares: Mutex<Option<(i64, i64)>>,
}

fn within(span: &Mutex<Option<(i64, i64)>>, now_ms: i64) -> bool {
    span.lock()
        .is_some_and(|(from, to)| (from..to).contains(&now_ms))
}

impl Live {
    /// The relay knows of all this device restored, as of now.
    pub(super) fn has_told(&self, now_ms: i64) {
        *self.told.lock() = Some((now_ms, now_ms.saturating_add(TELL_EVERY_MS)));
    }

    /// Whether the shares' copies are due a look now, which this counts as.
    pub(crate) fn shares_due(&self, now_ms: i64) -> bool {
        let due = !within(&self.shares, now_ms);
        if due {
            *self.shares.lock() = Some((now_ms, now_ms.saturating_add(LOOK_EVERY_MS)));
        }
        due
    }

    /// The relay does not know what it was told.
    pub(super) fn could_not_tell(&self, now_ms: i64) {
        *self.told.lock() = Some((now_ms, now_ms.saturating_add(TELL_REFUSED_EVERY_MS)));
    }
}

/// Entity `id`, an attachment or a task, was written in a way that could remove
/// a blob or bring one back.
pub(crate) fn note_change(tx: &Transaction<'_>, id: &[u8; 16]) -> rusqlite::Result<()> {
    tx.prepare(
        "INSERT OR IGNORE INTO blob_checks (blob_id)
         SELECT blob_id FROM attachments WHERE id = ?1
         UNION ALL SELECT thumbnail_blob_id FROM attachments
             WHERE id = ?1 AND thumbnail_blob_id IS NOT NULL
         UNION ALL SELECT blob_id FROM attachments
             WHERE parent_kind = 'task' AND parent_id = ?1
         UNION ALL SELECT thumbnail_blob_id FROM attachments
             WHERE parent_kind = 'task' AND parent_id = ?1 AND thumbnail_blob_id IS NOT NULL",
    )?
    .execute(params![&id[..]])?;
    Ok(())
}

/// What became of a blob since this device last looked.
enum Seen {
    /// It is removed by an op that is not on record.
    Removed(Option<(BlobRef, Option<Stamp>)>),
    /// It is live and the relay has to be told: brought back by an op it has
    /// not been told of, or on record as removed.
    Returned(Option<RemovingOp>),
    Unchanged,
}

impl Core {
    /// Record every removed blob with the op that removed it, starting the 30
    /// days of each whose op is new, and every one brought back; and add the
    /// time since the last look to those that stayed removed.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn note_removed_blobs(&self) -> Result<(), CoreError> {
        while self.look_at_changed_blobs()? {}
        while self.witness_removals()? {}
        Ok(())
    }

    /// The first step of [`Self::note_removed_blobs`] for a few blobs. `true`
    /// when there may be more.
    ///
    /// # Errors
    /// Storage failures.
    pub(super) fn look_at_changed_blobs(&self) -> Result<bool, CoreError> {
        let now_ms = self.wall_ms();
        let looked = look_at_noted(&mut self.db(), now_ms)?;
        if looked > 0 {
            // What is found is due before anything the last pass foresaw.
            *self.removals().quiet.lock() = None;
        }
        Ok(looked == AT_ONCE)
    }

    /// Add what passed since the last look to the time a few removed blobs are
    /// known to have been so, at most [`MAX_WITNESSED_MS`] each. `true` when
    /// there may be more.
    ///
    /// # Errors
    /// Storage failures.
    pub(super) fn witness_removals(&self) -> Result<bool, CoreError> {
        Ok(witness(self.db().conn(), self.wall_ms())?)
    }

    /// The next few live blobs to ask the relay for: brought back by an op it
    /// has not been told of, or lost and not asked for in a while. `after` is
    /// where the last call got to; `None` is the end.
    pub(super) fn returns_due(
        &self,
        after: &mut [u8; 16],
    ) -> Result<Option<Vec<Return>>, CoreError> {
        let now_ms = self.wall_ms();
        let db = self.db();
        let conn = db.conn();
        let rows = {
            let mut stmt = conn.prepare(&format!(
                "SELECT b.blob_id, b.stream_id, b.device_id, b.seq FROM blob_returns b
                 LEFT JOIN blob_removals r ON r.blob_id = b.blob_id
                 WHERE b.blob_id > ?1 AND (b.asked_at_ms IS NULL
                     OR (NOT b.settled AND NOT (?2 - b.asked_at_ms BETWEEN 0 AND ?3 - 1))
                     OR (b.settled AND r.lost_at_ms IS NOT NULL
                         AND NOT (?2 - b.asked_at_ms BETWEEN 0 AND ?4 - 1)))
                 ORDER BY b.blob_id LIMIT {AT_ONCE}"
            ))?;
            let rows = stmt
                .query_map(
                    params![&after[..], now_ms, REFUSED_RETURN_EVERY_MS, LOST_EVERY_MS],
                    |r| Ok(to16(&r.get::<_, Vec<u8>>(0)?).zip(Some(read_op(r, 1)?))),
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        let Some((last, _)) = rows.iter().flatten().next_back() else {
            return Ok(None);
        };
        *after = *last;
        let mut due = Vec::new();
        for (blob_id, brought_back_by) in rows.into_iter().flatten() {
            // Removed again since: noted, and the next pass sees to it.
            if let Some((_, blob)) = live_blob(conn, &blob_id)? {
                due.push(Return {
                    blob_id,
                    relay_id: relay_name(&blob),
                    brought_back_by,
                });
            }
        }
        Ok(Some(due))
    }

    /// Whether no op changed what is removed and nothing is due yet, so that a
    /// pass has nothing to read. Two rows.
    pub(super) fn nothing_to_settle(&self) -> Result<bool, CoreError> {
        let live = self.removals();
        if !within(&live.quiet, self.wall_ms()) || any_noted(self.db().conn())? {
            return Ok(false);
        }
        let held_back = live.held_back.load(std::sync::atomic::Ordering::Relaxed);
        Ok(!held_back || self.knows_it_is_behind()?)
    }

    /// A pass has done all there was: work out when there is something again.
    /// `asked` is whether it could ask the relay to let files go.
    pub(super) fn note_settled(&self, asked: bool) -> Result<(), CoreError> {
        let now_ms = self.wall_ms();
        let next: Option<i64> = self.db().conn().query_row(
            &format!(
                "SELECT MIN(due) FROM (
                 SELECT looked_at_ms + ?1 AS due FROM blob_removals
                  WHERE lost_at_ms IS NULL AND NOT (collected AND erased_at_ms IS NOT NULL)
                 UNION ALL
                 SELECT COALESCE(asked_at_ms + ask_after_ms, 0) FROM blob_removals r
                  WHERE ?2 AND lost_at_ms IS NULL AND relay_id IS NOT NULL AND seq IS NOT NULL
                    AND NOT (collected AND erased_at_ms IS NOT NULL) AND NOT {}
                 UNION ALL
                 SELECT COALESCE(asked_at_ms + ?3, 0) FROM blob_returns WHERE NOT settled
                 UNION ALL
                 SELECT b.asked_at_ms + ?4 FROM blob_returns b
                   JOIN blob_removals r ON r.blob_id = b.blob_id
                  WHERE b.settled AND r.lost_at_ms IS NOT NULL)",
                forked_sql("r")
            ),
            params![LOOK_EVERY_MS, asked, REFUSED_RETURN_EVERY_MS, LOST_EVERY_MS],
            |r| r.get(0),
        )?;
        let live = self.removals();
        *live.quiet.lock() = Some((now_ms, next.unwrap_or(i64::MAX)));
        live.held_back
            .store(!asked, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// Whether the relay is due to hear that it knows of all this device
    /// restored.
    pub(super) fn owes_the_relay_word(&self) -> bool {
        !within(&self.removals().told, self.wall_ms())
    }

    /// Whether everything made here has reached the relay: each op, and each
    /// blob one of them brought back. The ops alone would not do, because
    /// another device may be saying meanwhile that the blob is removed.
    pub(super) fn has_told_everything(&self) -> Result<bool, CoreError> {
        let db = self.db();
        let untold: bool = db.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM outbox WHERE acked_at_ms IS NULL)
                 OR EXISTS (SELECT 1 FROM blob_returns WHERE NOT settled)",
            [],
            |r| r.get(0),
        )?;
        Ok(!untold && !any_noted(db.conn())?)
    }

    /// Whether this device knows of ops it has not applied: held back for a
    /// key, written by a newer build, or missing. One of them could be the
    /// restore, so it lets nothing go until it has them.
    pub(super) fn knows_it_is_behind(&self) -> Result<bool, CoreError> {
        let waiting: bool = self.db().conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM deferred_ops) OR EXISTS (SELECT 1 FROM parked_ops)",
            [],
            |r| r.get(0),
        )?;
        // A gap in a Stream somebody shares hides nothing of the account's own.
        let (needs_update, other_gaps) = self.sync_live().gap_fields();
        let gap = other_gaps || needs_update.iter().any(|n| n.granter_identity_id.is_none());
        Ok(waiting || gap || self.sync_chain_wanted() > 0)
    }
}

/// Conclude what became of the first [`AT_ONCE`] blobs that ops noted in the
/// vault `db`, and return how many there were.
pub(super) fn look_at_noted(db: &mut Db, now_ms: i64) -> Result<usize, CoreError> {
    let noted = {
        let mut stmt = db
            .conn()
            .prepare("SELECT blob_id FROM blob_checks ORDER BY blob_id LIMIT ?1")?;
        let rows = stmt
            .query_map([i64::try_from(AT_ONCE).unwrap_or(i64::MAX)], |r| {
                r.get::<_, Vec<u8>>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    if noted.is_empty() {
        return Ok(0);
    }
    let mut seen = Vec::with_capacity(noted.len());
    for blob_id in noted.iter().filter_map(|raw| to16(raw)) {
        seen.push((blob_id, look_at(db.conn(), &blob_id)?));
    }
    db.with_tx(|tx| {
        for (blob_id, seen) in &seen {
            match seen {
                Seen::Removed(on_record) => {
                    if let Some((blob, by)) = on_record {
                        note_removal(tx, blob, by.as_ref(), now_ms)?;
                    }
                    // The relay is asked for what is live only. Another
                    // restore is another op, and noted like the first.
                    tx.prepare("DELETE FROM blob_returns WHERE blob_id = ?1")?
                        .execute(params![&blob_id[..]])?;
                }
                Seen::Returned(by) => note_return(tx, blob_id, by.as_ref(), false, None)?,
                Seen::Unchanged => {}
            }
        }
        for raw in &noted {
            tx.prepare("DELETE FROM blob_checks WHERE blob_id = ?1")?
                .execute(params![raw])?;
        }
        Ok(())
    })?;
    Ok(noted.len())
}

/// Add what passed since the last look, at most [`MAX_WITNESSED_MS`], to the
/// witnessed time of a few removed blobs. `true` when there may be more.
///
/// A clock that has gone back was ahead at the last look, and what that look
/// added was not all real. As much comes off as such a look can have added, so a
/// clock that is wrong at every launch and put right after each adds nothing,
/// however often.
pub(super) fn witness(conn: &Connection, now_ms: i64) -> rusqlite::Result<bool> {
    let n = conn.execute(
        &format!(
            "UPDATE blob_removals
             SET kept_ms = CASE WHEN {} THEN
                     MAX(kept_ms + MAX(MIN(?1 - looked_at_ms, ?2), -?2), 0)
                     ELSE kept_ms END,
                 looked_at_ms = ?1
             WHERE blob_id IN (
                 SELECT blob_id FROM blob_removals
                 WHERE lost_at_ms IS NULL AND NOT (collected AND erased_at_ms IS NOT NULL)
                   AND NOT (?1 - looked_at_ms BETWEEN 0 AND ?3)
                 LIMIT {AT_ONCE})",
            removed_sql("blob_id")
        ),
        params![now_ms, MAX_WITNESSED_MS, LOOK_EVERY_MS - 1],
    )?;
    Ok(n == AT_ONCE)
}

fn any_noted(conn: &Connection) -> rusqlite::Result<bool> {
    conn.prepare("SELECT EXISTS (SELECT 1 FROM blob_checks)")?
        .query_row([], |r| r.get(0))
}

/// What the vault says of `blob_id`, against what is on record.
fn look_at(conn: &Connection, blob_id: &[u8; 16]) -> Result<Seen, CoreError> {
    // A lost blob's record is as good as none: removed again, it starts over.
    let on_record: Option<Option<RemovingOp>> = conn
        .prepare(
            "SELECT stream_id, device_id, seq FROM blob_removals
             WHERE blob_id = ?1 AND lost_at_ms IS NULL",
        )?
        .query_row(params![&blob_id[..]], |r| read_op(r, 0))
        .optional()?;
    if let Some((attachment, by)) = removed_blob(conn, blob_id)? {
        if on_record == Some(by.as_ref().map(Stamp::op)) {
            return Ok(Seen::Removed(None));
        }
        let att: Option<Attachment> = read_attachment(conn, &attachment)?;
        let blob = att.and_then(|a| named_blob(&a, blob_id));
        return Ok(Seen::Removed(blob.map(|b| (b, by))));
    }
    let Some((_, by)) = returned_blob(conn, blob_id)? else {
        return Ok(Seen::Unchanged);
    };
    let by = by.as_ref().map(Stamp::op);
    let told: Option<Option<RemovingOp>> = conn
        .prepare("SELECT stream_id, device_id, seq FROM blob_returns WHERE blob_id = ?1")?
        .query_row(params![&blob_id[..]], |r| read_op(r, 0))
        .optional()?;
    // An op already on this list is on its way, or the relay answered for it.
    let news = match told {
        Some(op) if op == by => false,
        _ => by.is_some(),
    };
    Ok(if news || on_record.is_some() {
        Seen::Returned(by)
    } else {
        Seen::Unchanged
    })
}

/// `blob_id` if it is live, with the newest op that may have brought it back: a
/// restore of an attachment or its task, or the creation of a second attachment
/// of the same blob.
fn returned_blob(conn: &Connection, blob_id: &[u8; 16]) -> rusqlite::Result<Option<Decided>> {
    // A `deleted` register the entity's creation wrote brought nothing back.
    let restored = |r: &str, e: &str| {
        format!(
            "{r}.seq IS NOT NULL AND NOT ({r}.device IS {e}.create_device
              AND {r}.seq IS {e}.create_seq AND {r}.stream IS {e}.create_stream)"
        )
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT n.id, {}, {}, {}, {},
                (EXISTS (SELECT 1 FROM attachments o WHERE o.blob_id = ?1 AND o.id <> n.id)
                 OR EXISTS (SELECT 1 FROM attachments o
                            WHERE o.thumbnail_blob_id = ?1 AND o.id <> n.id)),
                ea.create_hlc_ms, ea.create_hlc_logical, ea.create_device, ea.create_seq,
                ea.create_stream
         {NAMED_FROM}
         LEFT JOIN merge_entities ea ON ea.entity_id = n.id
         LEFT JOIN merge_entities et ON et.entity_id = t.id
         WHERE n.blob = ?1 AND n.deleted = 0 AND COALESCE(t.deleted, 0) = 0",
        restored("ra", "ea"),
        restored("rt", "et"),
        stamp_sql("ra"),
        stamp_sql("rt"),
    ))?;
    let mut rows = stmt.query(params![&blob_id[..]])?;
    let mut latest = None;
    while let Some(r) = rows.next()? {
        let own = Stamp::read(r, 3)?.filter(|_| r.get(1).unwrap_or(false));
        let task = Stamp::read(r, 8)?.filter(|_| r.get(2).unwrap_or(false));
        let made = Stamp::read(r, 14)?.filter(|_| r.get(13).unwrap_or(false));
        let by = [own, task, made].into_iter().flatten().max();
        keep_latest(&mut latest, r, by)?;
    }
    Ok(latest)
}

fn note_removal(
    tx: &Transaction<'_>,
    blob: &BlobRef,
    by: Option<&Stamp>,
    now_ms: i64,
) -> rusqlite::Result<()> {
    let op = by.map(Stamp::op);
    tx.prepare(
        "INSERT OR REPLACE INTO blob_removals
         (blob_id, attachment_id, relay_id, stream_id, device_id, seq, removed_at_ms, looked_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?
    .execute(params![
        &blob.blob_id[..],
        &blob.attachment.bytes()[..],
        relay_name(blob).as_ref().map(|id| &id[..]),
        op.as_ref().map(|op| &op.stream_id[..]),
        op.as_ref().map(|op| &op.device_id[..]),
        op.map(|op| i64::try_from(op.seq).unwrap_or(i64::MAX)),
        by.map_or(now_ms, |s| s.hlc_ms),
        now_ms,
    ])?;
    Ok(())
}

/// Record that `blob_id` was brought back by `by`, when the relay was last
/// asked for it, and whether it answered.
pub(super) fn note_return(
    conn: &Connection,
    blob_id: &[u8; 16],
    by: Option<&RemovingOp>,
    settled: bool,
    asked_at_ms: Option<i64>,
) -> rusqlite::Result<()> {
    conn.prepare(
        "INSERT OR REPLACE INTO blob_returns
         (blob_id, stream_id, device_id, seq, settled, asked_at_ms) VALUES (?, ?, ?, ?, ?, ?)",
    )?
    .execute(params![
        &blob_id[..],
        by.map(|op| &op.stream_id[..]),
        by.map(|op| &op.device_id[..]),
        by.map(|op| i64::try_from(op.seq).unwrap_or(i64::MAX)),
        settled,
        asked_at_ms,
    ])?;
    Ok(())
}
