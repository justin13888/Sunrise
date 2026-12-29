//! [`Store::device_standings`](crate::store::Store::device_standings) and
//! [`Store::revoke_devices_again`](crate::store::Store::revoke_devices_again)
//! over Postgres.

use std::collections::HashMap;

use super::lifecycle::lock_account;
use super::{signed, unavailable, PgStore};
use crate::op_sig::{device_id_of, frame_has_op_above};
use crate::store::standing::{standing, UNREGISTERED};
use crate::store::tx::op;
use crate::store::{mint_id, MetadataError, Retold, RetoldRevocation, Standing};

impl PgStore {
    pub(super) async fn device_standings(
        &self,
        account_id: &str,
        vault_device_ids: &[String],
    ) -> Result<HashMap<String, Standing>, MetadataError> {
        let _op = op("store.device_standings");
        let rows = self
            .client()
            .await?
            .query(
                "SELECT asked.id, bool_and(d.revoked) FROM unnest($2::text[]) AS asked (id)
                 LEFT JOIN devices d ON d.account_id = $1 AND d.vault_device_id = asked.id
                 GROUP BY asked.id",
                &[&account_id, &vault_device_ids],
            )
            .await
            .map_err(unavailable)?;
        Ok(rows
            .iter()
            .map(|r| (r.get(0), standing(r.get(1))))
            .collect())
    }

    pub(super) async fn revoke_devices_again(
        &self,
        account_id: &str,
        told: &RetoldRevocation<'_>,
        now_ms: u64,
    ) -> Result<Retold, MetadataError> {
        let _op = op("store.revoke_devices_again");
        let (now, signed_at) = (signed(now_ms), signed(told.revoked_by.at_ms));
        let mut c = self.client().await?;
        let tx = c.transaction().await.map_err(unavailable)?;
        // Serialises against a registration, a revoke and a reinstatement.
        lock_account(&tx, account_id).await?;
        let ids: Vec<String> = tx
            .query(
                "UPDATE devices SET revoked = TRUE, revoked_at_ms = $4, revoked_by_key = $5,
                 revoked_signed_at_ms = $6
                 WHERE account_id = $1 AND NOT revoked
                 AND (vault_device_id = $2 OR device_pub_s = $3)
                 RETURNING device_id",
                &[
                    &account_id,
                    &told.vault_device_id,
                    &told.device_pub_s,
                    &now,
                    &told.revoked_by.key,
                    &signed_at,
                ],
            )
            .await
            .map_err(unavailable)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        // Read last, under the lock: an op that commits after this is followed
        // by a reinstatement that waits for the lock, and finds the rows revoked.
        if !told.by_maker && has_more(&tx, told).await? {
            // Dropped uncommitted, which undoes the update.
            return Ok(Retold::Behind);
        }
        tx.execute("DELETE FROM push_tokens WHERE device_id = ANY($1)", &[&ids])
            .await
            .map_err(unavailable)?;
        let known = tx
            .query_opt(
                "SELECT 1 FROM devices WHERE account_id = $1 AND vault_device_id = $2 LIMIT 1",
                &[&account_id, &told.vault_device_id],
            )
            .await
            .map_err(unavailable)?
            .is_some();
        if !known {
            let Some(key) = told.device_pub_s else {
                return Err(MetadataError::NotFound);
            };
            tx.execute(
                "INSERT INTO devices (device_id, account_id, device_pub_s, vault_device_id,
                     nickname, platform, created_at_ms, last_seen_at_ms, revoked,
                     revoked_at_ms, revoked_by_key, revoked_signed_at_ms)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $7, TRUE, $7, $8, $9)",
                &[
                    &mint_id(now_ms),
                    &account_id,
                    &key,
                    &told.vault_device_id,
                    &UNREGISTERED.0,
                    &UNREGISTERED.1,
                    &now,
                    &told.revoked_by.key,
                    &signed_at,
                ],
            )
            .await
            .map_err(unavailable)?;
        }
        tx.commit().await.map_err(unavailable)?;
        Ok(Retold::Revoked(ids.len()))
    }
}

/// Whether the log has, or had, an op of the maker above `told.seen_seq`, as
/// [`Store::revoke_devices_again`](crate::store::Store::revoke_devices_again)
/// counts them.
async fn has_more(
    tx: &tokio_postgres::Transaction<'_>,
    told: &RetoldRevocation<'_>,
) -> Result<bool, MetadataError> {
    let (account_h, stream_id) = told.log;
    let (maker, seen) = (device_id_of(&told.maker_key), signed(told.seen_seq));
    // The lowest claim first: what is made up to get in the way is high. One at
    // a time, because together they may be the whole log.
    let frames = tx
        .query(
            "SELECT f.id FROM relay_frame_heads h JOIN relay_frames f ON f.id = h.frame_id
             WHERE f.account_h = $1 AND f.stream_id = $2 AND h.device_id = $3 AND h.max_seq > $4
             ORDER BY h.max_seq",
            &[&&account_h[..], &&stream_id[..], &&maker[..], &seen],
        )
        .await
        .map_err(unavailable)?;
    for frame in frames {
        let row = tx
            .query_opt(
                "SELECT bytes FROM relay_frames WHERE id = $1",
                &[&frame.get::<_, i64>(0)],
            )
            .await
            .map_err(unavailable)?;
        let has = |row: &tokio_postgres::Row| {
            frame_has_op_above(row.get(0), &stream_id, &told.maker_key, told.seen_seq)
        };
        if row.as_ref().is_some_and(has) {
            return Ok(true);
        }
    }
    // Last, because retention may delete a frame between two of these reads, and
    // raises the number in the transaction that does.
    let deleted = tx
        .query_opt(
            "SELECT 1 FROM relay_evicted WHERE account_h = $1 AND stream_id = $2
             AND device_id = $3 AND evicted_through > $4",
            &[&&account_h[..], &&stream_id[..], &&maker[..], &seen],
        )
        .await
        .map_err(unavailable)?;
    Ok(deleted.is_some())
}
