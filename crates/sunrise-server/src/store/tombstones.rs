//! The removal of a blob: what `DELETE /api/v1/blobs/{blob_id}` records, when
//! the bytes may go, and how a restore or an upload calls it off.
//!
//! A tombstone passes through these states, each a column of its row:
//!
//! 1. **Marked** (`tombstoned_at_ms`): a device said which op removed the
//!    blob. The grace period runs from here, less what the device says has
//!    passed already.
//! 2. **Confirmed** (`confirmed_at_ms`): the period is over, and a device that
//!    is up to date said again that the blob is removed, once every other
//!    device in use had said, since the period ended, that this relay knows of
//!    all it restored. Whatever one of them restored while it was away would
//!    have called the removal off by then. Being connected is not enough: a
//!    session can end after the relay has heard from the device and before it
//!    has heard of the restore.
//! 3. **Collecting** (`collecting_at_ms`): one maintenance pass has taken the
//!    row and is deleting the bytes. Neither a restore nor an upload may take
//!    it from there.
//! 4. **Collected** (`collected_at_ms`): the bytes are gone. The row stays,
//!    which is how a restore that comes later learns that the file was here
//!    and is erased, rather than never uploaded.
//!
//! A restore takes a row out of either of the first two, and an upload of the
//! same bytes out of any but the third. The row stays and says when
//! (`restored_at_ms`), for as long as the period: another device may be saying
//! at this moment that the blob is removed, by an op the restore undid and it
//! has not heard so. No removal is counted from before the last restore, so one
//! that is really over again has a whole period, and one that is not is called
//! off long before that.
//!
//! A device may still hold a collected blob, restore it and delete it again.
//! That is another removal, of copies this relay never sees go, so the row
//! passes through the first two states again before its answer says that they
//! may.

use rusqlite::params;

use super::{unsigned, Store, StoreError};

/// SQLite migration 0012, and therefore frozen: the states after the mark, the
/// last time the blob was restored, and how far each device has told of its
/// restores ([`Store::restores_told`]).
///
/// A restore keeps a row of its own, with [`NOT_MARKED`] for its mark.
pub(super) const SCHEMA: &str = r"
ALTER TABLE blob_tombstones ADD COLUMN confirmed_at_ms INTEGER;
ALTER TABLE blob_tombstones ADD COLUMN collecting_at_ms INTEGER;
ALTER TABLE blob_tombstones ADD COLUMN collected_at_ms INTEGER;
ALTER TABLE blob_tombstones ADD COLUMN restored_at_ms INTEGER;
ALTER TABLE devices ADD COLUMN restores_told_at_ms INTEGER;";

/// What a device says of a blob it holds to be removed, as
/// `DELETE /blobs/{blob_id}` carries it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTombstone {
    /// The blob's 16-byte content key.
    pub blob_key: [u8; 16],
    /// The stream the removing op was published in.
    pub stream_id: [u8; 16],
    /// The device that published it.
    pub origin_device: [u8; 16],
    /// Its `seq` from that device.
    pub seq: u64,
    /// The relay device row that asks, which speaks for itself and so is not
    /// waited for. `None` where no device signed.
    pub deleted_by: Option<String>,
    /// How long ago the device says the blob was removed.
    pub removed_for_ms: u64,
    /// Whether the period is over by the device's own clock as well.
    pub period_over: bool,
}

/// The clock and the deadlines a removal is judged by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemovalTerms {
    /// The relay's clock.
    pub now_ms: u64,
    /// How long a removed blob is kept.
    pub grace_ms: u64,
    /// How recently a device must have declared a cursor to be waited for.
    pub device_wait_ms: u64,
    /// How much longer to wait where no device signs.
    pub unsigned_wait_ms: u64,
    /// How long a confirmed removal still waits for a restore on its way.
    pub settle_ms: u64,
}

/// Where a removal stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobRemoval {
    /// When the grace period ends, or ended.
    pub period_ends_at_ms: u64,
    /// Whether the bytes are gone, or going, by the removal asked about.
    pub collected: bool,
}

/// What a tombstone's row holds, as both backends read it back.
#[derive(Debug, Clone, Copy)]
pub(super) struct Row {
    pub(super) tombstoned_at_ms: u64,
    pub(super) confirmed_at_ms: Option<u64>,
    pub(super) collecting: bool,
    pub(super) collected: bool,
    /// Whether it is about the op the request names. It is not while a pass is
    /// deleting the bytes by an older one.
    pub(super) same_op: bool,
}

impl Row {
    /// The answer to the device that asked.
    pub(super) fn removal(self, terms: &RemovalTerms) -> BlobRemoval {
        if !self.same_op {
            return BlobRemoval {
                period_ends_at_ms: terms.now_ms.saturating_add(terms.grace_ms),
                collected: false,
            };
        }
        let settled = self
            .confirmed_at_ms
            .is_some_and(|at| at.saturating_add(terms.settle_ms) <= terms.now_ms);
        BlobRemoval {
            period_ends_at_ms: self.tombstoned_at_ms.saturating_add(terms.grace_ms),
            collected: self.collecting || (self.collected && settled),
        }
    }

    /// Whether `t` may confirm the removal, but for the devices it has to
    /// wait for.
    ///
    /// Where no device signed, the relay cannot tell one device from another,
    /// so none can be waited for by name. It waits longer for all of them.
    pub(super) fn confirmable(self, t: &NewTombstone, terms: &RemovalTerms) -> bool {
        let unsigned_wait = if t.deleted_by.is_none() {
            terms.unsigned_wait_ms
        } else {
            0
        };
        self.same_op
            && self.confirmed_at_ms.is_none()
            && !self.collecting
            && t.period_over
            && terms.now_ms
                >= self
                    .removal(terms)
                    .period_ends_at_ms
                    .saturating_add(unsigned_wait)
    }
}

fn signed(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

/// The mark of a blob that is not removed: one restored, or uploaded again. It
/// is later than any other, so the next mark replaces it.
pub(super) const NOT_MARKED: i64 = i64::MAX;

/// SQL for "no stream's snapshot pin and no key bundle pin names the blob of
/// tombstone `t`". A pinned blob is not an attachment, and only a newer pin
/// releases it. The same text in both dialects.
pub(super) const NOT_PINNED: &str = "NOT EXISTS (SELECT 1 FROM stream_snapshots s
         WHERE s.account_id = t.account_id AND s.blob_key = t.blob_key)
     AND NOT EXISTS (SELECT 1 FROM key_bundles k
         WHERE k.account_id = t.account_id AND k.blob_key = t.blob_key)";

impl Store {
    /// Record that a device holds a blob to be removed, and confirm the
    /// removal where that is due.
    ///
    /// The first mark of one removing op starts the period, and an earlier
    /// start a device can vouch for moves it back; a different op starts it
    /// again, because the blob was restored in between. A blob the relay does
    /// not hold is marked too: its uploader may still be on its way.
    ///
    /// The removal is confirmed once the period is over and no other device in
    /// use is outstanding. A device is **in use** when it is unrevoked and has
    /// declared a cursor within `device_wait_ms`, so a lost phone does not hold
    /// a blob for ever. It is **outstanding** until it has acknowledged the
    /// removing op and has said that this relay knows of everything it had
    /// restored at some moment since the period ended
    /// ([`Store::restores_told`]). A device that never says so, because it is
    /// older or was cut off, holds the blob for as long as it is in use.
    pub fn mark_blob_removed(
        &self,
        account_id: &str,
        t: &NewTombstone,
        terms: &RemovalTerms,
    ) -> Result<BlobRemoval, StoreError> {
        let mut conn = self.tx("store.mark_blob_removed");
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO blob_tombstones AS t
                 (account_id, blob_key, stream_id, origin_device, seq, deleted_by, tombstoned_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (account_id, blob_key) DO UPDATE
                SET tombstoned_at_ms = MAX(COALESCE(t.restored_at_ms, 0), CASE
                        WHEN t.stream_id = excluded.stream_id
                         AND t.origin_device = excluded.origin_device
                         AND t.seq = excluded.seq
                        THEN MIN(t.tombstoned_at_ms, excluded.tombstoned_at_ms)
                        ELSE excluded.tombstoned_at_ms END),
                    confirmed_at_ms = CASE
                        WHEN t.stream_id = excluded.stream_id
                         AND t.origin_device = excluded.origin_device
                         AND t.seq = excluded.seq
                        THEN t.confirmed_at_ms END,
                    stream_id = excluded.stream_id,
                    origin_device = excluded.origin_device,
                    seq = excluded.seq,
                    deleted_by = excluded.deleted_by
              WHERE t.collecting_at_ms IS NULL",
            params![
                account_id,
                &t.blob_key[..],
                &t.stream_id[..],
                &t.origin_device[..],
                signed(t.seq),
                t.deleted_by,
                signed(terms.now_ms.saturating_sub(t.removed_for_ms)),
            ],
        )?;
        let row = tx.query_row(
            "SELECT tombstoned_at_ms, confirmed_at_ms, collecting_at_ms IS NOT NULL,
                    collected_at_ms IS NOT NULL,
                    stream_id = ?3 AND origin_device = ?4 AND seq = ?5
               FROM blob_tombstones WHERE account_id = ?1 AND blob_key = ?2",
            params![
                account_id,
                &t.blob_key[..],
                &t.stream_id[..],
                &t.origin_device[..],
                signed(t.seq),
            ],
            |r| {
                Ok(Row {
                    tombstoned_at_ms: unsigned(r.get(0)?),
                    confirmed_at_ms: r.get::<_, Option<i64>>(1)?.map(unsigned),
                    collecting: r.get(2)?,
                    collected: r.get(3)?,
                    same_op: r.get(4)?,
                })
            },
        )?;
        let removal = row.removal(terms);
        if row.confirmable(t, terms) {
            tx.execute(
                "UPDATE blob_tombstones AS t SET confirmed_at_ms = ?3
                  WHERE t.account_id = ?1 AND t.blob_key = ?2
                    AND NOT EXISTS (
                        SELECT 1 FROM devices d
                         WHERE d.account_id = t.account_id
                           AND d.revoked = 0
                           AND d.device_id IS NOT ?4
                           AND EXISTS (SELECT 1 FROM device_cursors c
                                        WHERE c.device_id = d.device_id
                                          AND c.reported_at_ms >= ?5)
                           AND NOT (
                               COALESCE(d.restores_told_at_ms, 0) >= ?6
                               AND EXISTS (SELECT 1 FROM device_cursors c
                                            WHERE c.device_id = d.device_id
                                              AND c.stream_id = t.stream_id
                                              AND c.origin_device = t.origin_device
                                              AND c.applied_seq >= t.seq)))",
                params![
                    account_id,
                    &t.blob_key[..],
                    signed(terms.now_ms),
                    t.deleted_by,
                    signed(terms.now_ms.saturating_sub(terms.device_wait_ms)),
                    signed(removal.period_ends_at_ms),
                ],
            )?;
        }
        tx.commit()?;
        Ok(removal)
    }

    /// Call a blob's removal off, returning whether it is too late: the bytes
    /// are gone or going.
    ///
    /// The row stays, unconfirmed and with no start, and says when: whatever
    /// removes the blob next has a period of its own, from now at the earliest.
    /// Rows from more than `grace_ms` ago no longer change that and go.
    pub fn restore_blob(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
        grace_ms: u64,
    ) -> Result<bool, StoreError> {
        let mut conn = self.tx("store.restore_blob");
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO blob_tombstones AS t
                 (account_id, blob_key, stream_id, origin_device, seq, tombstoned_at_ms,
                  restored_at_ms)
             VALUES (?1, ?2, ?3, ?3, 0, ?4, ?5)
             ON CONFLICT (account_id, blob_key) DO UPDATE
                SET confirmed_at_ms = NULL,
                    tombstoned_at_ms = excluded.tombstoned_at_ms,
                    restored_at_ms = excluded.restored_at_ms
              WHERE t.collecting_at_ms IS NULL",
            params![
                account_id,
                &blob_key[..],
                &[0u8; 16][..],
                NOT_MARKED,
                signed(now_ms),
            ],
        )?;
        tx.execute(
            "DELETE FROM blob_tombstones
              WHERE account_id = ?1 AND tombstoned_at_ms = ?2 AND restored_at_ms < ?3
                AND collecting_at_ms IS NULL AND collected_at_ms IS NULL",
            params![
                account_id,
                NOT_MARKED,
                signed(now_ms.saturating_sub(grace_ms)),
            ],
        )?;
        let erased = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM blob_tombstones
              WHERE account_id = ?1 AND blob_key = ?2
                AND (collecting_at_ms IS NOT NULL OR collected_at_ms IS NOT NULL))",
            params![account_id, &blob_key[..]],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(erased)
    }

    /// Record that this relay knows of everything `device_id` had restored by
    /// `as_of_ms`, on the relay's clock: the ops, and the blobs they brought
    /// back. Only ever moves forward.
    pub fn restores_told(&self, device_id: &str, as_of_ms: u64) -> Result<(), StoreError> {
        self.tx("store.restores_told").execute(
            "UPDATE devices SET restores_told_at_ms = MAX(COALESCE(restores_told_at_ms, 0), ?2)
              WHERE device_id = ?1",
            params![device_id, signed(as_of_ms)],
        )?;
        Ok(())
    }

    /// Forget every removal of a blob whose bytes are being committed again,
    /// returning whether they may be: `false` while a pass that took it at or
    /// after `claimed_since_ms` is still deleting the old ones.
    ///
    /// A blob that was collected or restored keeps its row, for the reason
    /// [`Store::restore_blob`]'s does.
    pub fn admit_blob(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
        claimed_since_ms: u64,
    ) -> Result<bool, StoreError> {
        let mut conn = self.tx("store.admit_blob");
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM blob_tombstones
              WHERE account_id = ?1 AND blob_key = ?2 AND restored_at_ms IS NULL
                AND collecting_at_ms IS NULL AND collected_at_ms IS NULL",
            params![account_id, &blob_key[..]],
        )?;
        tx.execute(
            "UPDATE blob_tombstones
                SET restored_at_ms = CASE
                        WHEN collected_at_ms IS NULL AND collecting_at_ms IS NULL
                        THEN restored_at_ms ELSE ?4 END,
                    tombstoned_at_ms = ?5, confirmed_at_ms = NULL,
                    collecting_at_ms = NULL, collected_at_ms = NULL
              WHERE account_id = ?1 AND blob_key = ?2
                AND (collecting_at_ms IS NULL OR collecting_at_ms < ?3)",
            params![
                account_id,
                &blob_key[..],
                signed(claimed_since_ms),
                signed(now_ms),
                NOT_MARKED,
            ],
        )?;
        let busy: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM blob_tombstones
              WHERE account_id = ?1 AND blob_key = ?2 AND collecting_at_ms IS NOT NULL)",
            params![account_id, &blob_key[..]],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(!busy)
    }

    /// The blobs a pass may take with [`Store::claim_blob`] on the same terms.
    pub fn collectable_blobs(
        &self,
        confirmed_by_ms: u64,
        claimed_since_ms: u64,
    ) -> Result<Vec<(String, [u8; 16])>, StoreError> {
        let conn = self.tx("store.collectable_blobs");
        let mut stmt = conn.prepare(&format!(
            "SELECT t.account_id, t.blob_key FROM blob_tombstones t
              WHERE t.confirmed_at_ms <= ?1 AND t.collected_at_ms IS NULL
                AND (t.collecting_at_ms IS NULL OR t.collecting_at_ms < ?2)
                AND {NOT_PINNED}
              ORDER BY t.tombstoned_at_ms"
        ))?;
        let rows = stmt
            .query_map(
                params![signed(confirmed_by_ms), signed(claimed_since_ms)],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)),
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(a, k)| <[u8; 16]>::try_from(k.as_slice()).ok().map(|k| (a, k)))
            .collect())
    }

    /// Take a blob to delete its bytes, returning whether it is still this
    /// pass's to take: confirmed by `confirmed_by_ms`, not pinned, and not
    /// taken since `claimed_since_ms`, before which a pass is one that died.
    pub fn claim_blob(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
        confirmed_by_ms: u64,
        claimed_since_ms: u64,
    ) -> Result<bool, StoreError> {
        let n = self.tx("store.claim_blob").execute(
            &format!(
                "UPDATE blob_tombstones AS t SET collecting_at_ms = ?3
                  WHERE t.account_id = ?1 AND t.blob_key = ?2
                    AND t.confirmed_at_ms <= ?4 AND t.collected_at_ms IS NULL
                    AND (t.collecting_at_ms IS NULL OR t.collecting_at_ms < ?5)
                    AND {NOT_PINNED}"
            ),
            params![
                account_id,
                &blob_key[..],
                signed(now_ms),
                signed(confirmed_by_ms),
                signed(claimed_since_ms),
            ],
        )?;
        Ok(n == 1)
    }

    /// Record that a claimed blob's bytes are gone.
    pub fn blob_collected(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
    ) -> Result<(), StoreError> {
        self.tx("store.blob_collected").execute(
            "UPDATE blob_tombstones SET collected_at_ms = ?3, collecting_at_ms = NULL
              WHERE account_id = ?1 AND blob_key = ?2 AND collecting_at_ms IS NOT NULL",
            params![account_id, &blob_key[..], signed(now_ms)],
        )?;
        Ok(())
    }
}
