//! `store::tombstones` on Postgres: the same states, and the same statements
//! but for the dialect.
//!
//! Each of these is one statement, or a transaction whose first statement
//! writes the row it goes on to read, so two nodes at one blob take turns.

use tokio_postgres::Transaction;

use super::{key16, signed, unavailable, unsigned, PgStore};
use crate::store::tombstones::{Row, NOT_MARKED, NOT_PINNED};
use crate::store::tx::op;
use crate::store::{BlobRemoval, BlobRemovals, MetadataError, NewTombstone, RemovalTerms};

impl PgStore {
    pub(super) async fn mark_blob_removed(
        &self,
        account_id: &str,
        t: &NewTombstone,
        terms: &RemovalTerms,
    ) -> Result<BlobRemoval, MetadataError> {
        let _op = op("store.mark_blob_removed");
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(unavailable)?;
        tx.execute(
            "INSERT INTO blob_tombstones AS t
                 (account_id, blob_key, stream_id, origin_device, seq, deleted_by, tombstoned_at_ms)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (account_id, blob_key) DO UPDATE
                SET tombstoned_at_ms = GREATEST(COALESCE(t.restored_at_ms, 0), CASE
                        WHEN t.stream_id = EXCLUDED.stream_id
                         AND t.origin_device = EXCLUDED.origin_device
                         AND t.seq = EXCLUDED.seq
                        THEN LEAST(t.tombstoned_at_ms, EXCLUDED.tombstoned_at_ms)
                        ELSE EXCLUDED.tombstoned_at_ms END),
                    confirmed_at_ms = CASE
                        WHEN t.stream_id = EXCLUDED.stream_id
                         AND t.origin_device = EXCLUDED.origin_device
                         AND t.seq = EXCLUDED.seq
                        THEN t.confirmed_at_ms END,
                    stream_id = EXCLUDED.stream_id,
                    origin_device = EXCLUDED.origin_device,
                    seq = EXCLUDED.seq,
                    deleted_by = EXCLUDED.deleted_by
              WHERE t.collecting_at_ms IS NULL",
            &[
                &account_id,
                &&t.blob_key[..],
                &&t.stream_id[..],
                &&t.origin_device[..],
                &signed(t.seq),
                &t.deleted_by,
                &signed(terms.now_ms.saturating_sub(t.removed_for_ms)),
            ],
        )
        .await
        .map_err(unavailable)?;
        let r = tx
            .query_one(
                "SELECT tombstoned_at_ms, confirmed_at_ms, collecting_at_ms IS NOT NULL,
                        collected_at_ms IS NOT NULL,
                        stream_id = $3 AND origin_device = $4 AND seq = $5
                   FROM blob_tombstones WHERE account_id = $1 AND blob_key = $2",
                &[
                    &account_id,
                    &&t.blob_key[..],
                    &&t.stream_id[..],
                    &&t.origin_device[..],
                    &signed(t.seq),
                ],
            )
            .await
            .map_err(unavailable)?;
        let row = Row {
            tombstoned_at_ms: unsigned(r.get(0)),
            confirmed_at_ms: r.get::<_, Option<i64>>(1).map(unsigned),
            collecting: r.get(2),
            collected: r.get(3),
            same_op: r.get(4),
        };
        let removal = row.removal(terms);
        if row.confirmable(t, terms) {
            tx.execute(
                "UPDATE blob_tombstones AS t SET confirmed_at_ms = $3
                  WHERE t.account_id = $1 AND t.blob_key = $2
                    AND NOT EXISTS (
                        SELECT 1 FROM devices d
                         WHERE d.account_id = t.account_id
                           AND NOT d.revoked
                           AND d.device_id IS DISTINCT FROM $4
                           AND EXISTS (SELECT 1 FROM device_cursors c
                                        WHERE c.device_id = d.device_id
                                          AND c.reported_at_ms >= $5)
                           AND NOT (
                               COALESCE(d.restores_told_at_ms, 0) >= $6
                               AND EXISTS (SELECT 1 FROM device_cursors c
                                            WHERE c.device_id = d.device_id
                                              AND c.stream_id = t.stream_id
                                              AND c.origin_device = t.origin_device
                                              AND c.applied_seq >= t.seq)))",
                &[
                    &account_id,
                    &&t.blob_key[..],
                    &signed(terms.now_ms),
                    &t.deleted_by,
                    &signed(terms.now_ms.saturating_sub(terms.device_wait_ms)),
                    &signed(removal.period_ends_at_ms),
                ],
            )
            .await
            .map_err(unavailable)?;
        }
        tx.commit().await.map_err(unavailable)?;
        Ok(removal)
    }

    pub(super) async fn restore_blob(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
        grace_ms: u64,
    ) -> Result<bool, MetadataError> {
        let _op = op("store.restore_blob");
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(unavailable)?;
        tx.execute(
            "INSERT INTO blob_tombstones AS t
                 (account_id, blob_key, stream_id, origin_device, seq, tombstoned_at_ms,
                  restored_at_ms)
             VALUES ($1, $2, $3, $3, 0, $4, $5)
             ON CONFLICT (account_id, blob_key) DO UPDATE
                SET confirmed_at_ms = NULL,
                    tombstoned_at_ms = EXCLUDED.tombstoned_at_ms,
                    restored_at_ms = EXCLUDED.restored_at_ms
              WHERE t.collecting_at_ms IS NULL",
            &[
                &account_id,
                &&blob_key[..],
                &&[0u8; 16][..],
                &NOT_MARKED,
                &signed(now_ms),
            ],
        )
        .await
        .map_err(unavailable)?;
        tx.execute(
            "DELETE FROM blob_tombstones
              WHERE account_id = $1 AND tombstoned_at_ms = $2 AND restored_at_ms < $3
                AND collecting_at_ms IS NULL AND collected_at_ms IS NULL",
            &[
                &account_id,
                &NOT_MARKED,
                &signed(now_ms.saturating_sub(grace_ms)),
            ],
        )
        .await
        .map_err(unavailable)?;
        let erased = exists(
            &tx,
            "SELECT EXISTS (SELECT 1 FROM blob_tombstones
              WHERE account_id = $1 AND blob_key = $2
                AND (collecting_at_ms IS NOT NULL OR collected_at_ms IS NOT NULL))",
            account_id,
            blob_key,
        )
        .await?;
        tx.commit().await.map_err(unavailable)?;
        Ok(erased)
    }

    pub(super) async fn restores_told(
        &self,
        device_id: &str,
        as_of_ms: u64,
    ) -> Result<(), MetadataError> {
        let _op = op("store.restores_told");
        self.client()
            .await?
            .execute(
                "UPDATE devices
                    SET restores_told_at_ms = GREATEST(COALESCE(restores_told_at_ms, 0), $2)
                  WHERE device_id = $1",
                &[&device_id, &signed(as_of_ms)],
            )
            .await
            .map_err(unavailable)?;
        Ok(())
    }

    pub(super) async fn admit_blob(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
        claimed_since_ms: u64,
    ) -> Result<bool, MetadataError> {
        let _op = op("store.admit_blob");
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(unavailable)?;
        tx.execute(
            "DELETE FROM blob_tombstones
              WHERE account_id = $1 AND blob_key = $2 AND restored_at_ms IS NULL
                AND collecting_at_ms IS NULL AND collected_at_ms IS NULL",
            &[&account_id, &&blob_key[..]],
        )
        .await
        .map_err(unavailable)?;
        tx.execute(
            "UPDATE blob_tombstones
                SET restored_at_ms = CASE
                        WHEN collected_at_ms IS NULL AND collecting_at_ms IS NULL
                        THEN restored_at_ms ELSE $4 END,
                    tombstoned_at_ms = $5, confirmed_at_ms = NULL,
                    collecting_at_ms = NULL, collected_at_ms = NULL
              WHERE account_id = $1 AND blob_key = $2
                AND (collecting_at_ms IS NULL OR collecting_at_ms < $3)",
            &[
                &account_id,
                &&blob_key[..],
                &signed(claimed_since_ms),
                &signed(now_ms),
                &NOT_MARKED,
            ],
        )
        .await
        .map_err(unavailable)?;
        let busy = exists(
            &tx,
            "SELECT EXISTS (SELECT 1 FROM blob_tombstones
              WHERE account_id = $1 AND blob_key = $2 AND collecting_at_ms IS NOT NULL)",
            account_id,
            blob_key,
        )
        .await?;
        tx.commit().await.map_err(unavailable)?;
        Ok(!busy)
    }

    pub(super) async fn collectable_blobs(
        &self,
        confirmed_by_ms: u64,
        claimed_since_ms: u64,
    ) -> Result<Vec<(String, [u8; 16])>, MetadataError> {
        let _op = op("store.collectable_blobs");
        let sql = format!(
            "SELECT t.account_id, t.blob_key FROM blob_tombstones t
              WHERE t.confirmed_at_ms <= $1 AND t.collected_at_ms IS NULL
                AND (t.collecting_at_ms IS NULL OR t.collecting_at_ms < $2)
                AND {NOT_PINNED}
              ORDER BY t.tombstoned_at_ms"
        );
        let rows = self
            .client()
            .await?
            .query(&sql, &[&signed(confirmed_by_ms), &signed(claimed_since_ms)])
            .await
            .map_err(unavailable)?;
        Ok(rows
            .iter()
            .filter_map(|r| key16(r.get(1)).map(|k| (r.get(0), k)))
            .collect())
    }

    pub(super) async fn claim_blob(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
        confirmed_by_ms: u64,
        claimed_since_ms: u64,
    ) -> Result<bool, MetadataError> {
        let _op = op("store.claim_blob");
        let sql = format!(
            "UPDATE blob_tombstones AS t SET collecting_at_ms = $3
              WHERE t.account_id = $1 AND t.blob_key = $2
                AND t.confirmed_at_ms <= $4 AND t.collected_at_ms IS NULL
                AND (t.collecting_at_ms IS NULL OR t.collecting_at_ms < $5)
                AND {NOT_PINNED}"
        );
        let n = self
            .client()
            .await?
            .execute(
                &sql,
                &[
                    &account_id,
                    &&blob_key[..],
                    &signed(now_ms),
                    &signed(confirmed_by_ms),
                    &signed(claimed_since_ms),
                ],
            )
            .await
            .map_err(unavailable)?;
        Ok(n == 1)
    }

    pub(super) async fn blob_collected(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
    ) -> Result<(), MetadataError> {
        let _op = op("store.blob_collected");
        self.client()
            .await?
            .execute(
                "UPDATE blob_tombstones SET collected_at_ms = $3, collecting_at_ms = NULL
                  WHERE account_id = $1 AND blob_key = $2 AND collecting_at_ms IS NOT NULL",
                &[&account_id, &&blob_key[..], &signed(now_ms)],
            )
            .await
            .map_err(unavailable)?;
        Ok(())
    }
}

/// The one yes or no that `sql` answers about a blob.
async fn exists(
    tx: &Transaction<'_>,
    sql: &str,
    account_id: &str,
    blob_key: &[u8; 16],
) -> Result<bool, MetadataError> {
    Ok(tx
        .query_one(sql, &[&account_id, &&blob_key[..]])
        .await
        .map_err(unavailable)?
        .get(0))
}

#[async_trait::async_trait]
impl BlobRemovals for PgStore {
    async fn mark_blob_removed(
        &self,
        account_id: &str,
        t: &NewTombstone,
        terms: &RemovalTerms,
    ) -> Result<BlobRemoval, MetadataError> {
        Self::mark_blob_removed(self, account_id, t, terms).await
    }
    async fn restore_blob(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
        grace_ms: u64,
    ) -> Result<bool, MetadataError> {
        Self::restore_blob(self, account_id, blob_key, now_ms, grace_ms).await
    }
    async fn restores_told(&self, device_id: &str, as_of_ms: u64) -> Result<(), MetadataError> {
        Self::restores_told(self, device_id, as_of_ms).await
    }
    async fn admit_blob(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
        claimed_since_ms: u64,
    ) -> Result<bool, MetadataError> {
        Self::admit_blob(self, account_id, blob_key, now_ms, claimed_since_ms).await
    }
    async fn claim_blob(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
        confirmed_by_ms: u64,
        claimed_since_ms: u64,
    ) -> Result<bool, MetadataError> {
        Self::claim_blob(
            self,
            account_id,
            blob_key,
            now_ms,
            confirmed_by_ms,
            claimed_since_ms,
        )
        .await
    }
    async fn blob_collected(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
    ) -> Result<(), MetadataError> {
        Self::blob_collected(self, account_id, blob_key, now_ms).await
    }
    async fn collectable_blobs(
        &self,
        confirmed_by_ms: u64,
        claimed_since_ms: u64,
    ) -> Result<Vec<(String, [u8; 16])>, MetadataError> {
        Self::collectable_blobs(self, confirmed_by_ms, claimed_since_ms).await
    }
}
