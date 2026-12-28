//! What the relay makes of the devices a vault names, and a revocation a device
//! tells it again (ADR-0086 §6).
//!
//! A relay put back from a backup has forgotten the revocations made since. The
//! devices of the account have not. One of them asks for the
//! [`Standing`] of the devices it knows to be revoked, and tells those the
//! relay still serves once more, on behalf of the device that revoked them.

use std::collections::HashMap;

use rusqlite::{params, OptionalExtension};

use super::{mint_id, unsigned, SignedBy, Store, StoreError};

/// What a relay does with a device named by its vault id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// It serves the device: a row carrying the id is active.
    Active,
    /// Every row carrying the id is revoked.
    Revoked,
    /// No row carries the id.
    Unknown,
}

/// A revocation told by a device that knows of it, for the one that made it.
#[derive(Debug, Clone, Copy)]
pub struct RetoldRevocation<'a> {
    /// The revoked device's vault id.
    pub vault_device_id: &'a str,
    /// The revoked device's signing key, where the caller knows it.
    pub device_pub_s: Option<&'a str>,
    /// Who made the revocation, and when at the latest. It is what a
    /// reinstatement is checked against, as after
    /// [`Store::revoke_devices_by_vault_id`].
    pub revoked_by: SignedBy<'a>,
    /// The log of the account the revocation is in: the account's key and the
    /// stream ([`crate::account_ns::account_key`]).
    pub log: ([u8; 16], [u8; 16]),
    /// The device that made it, as the log names it.
    pub maker: [u8; 16],
    /// The highest `seq` of `maker` in that log the caller has applied.
    pub seen_seq: u64,
}

/// What [`Store::revoke_devices_again`] came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retold {
    /// No row of the device is active: this many were until now.
    Revoked(usize),
    /// The log has an op of the maker the caller has not applied, which may be
    /// the withdrawal of this revocation. Nothing changed.
    Behind,
}

/// The name and platform of a device this relay only knows to be revoked.
pub(super) const UNREGISTERED: (&str, &str) = ("(not registered)", "unknown");

impl Store {
    /// The [`Standing`] of each of `vault_device_ids` on this account.
    pub fn device_standings(
        &self,
        account_id: &str,
        vault_device_ids: &[String],
    ) -> Result<HashMap<String, Standing>, StoreError> {
        let conn = self.tx("store.device_standings");
        let mut stmt = conn.prepare(
            "SELECT MIN(revoked) FROM devices WHERE account_id = ?1 AND vault_device_id = ?2",
        )?;
        vault_device_ids
            .iter()
            .map(|id| {
                let revoked: Option<bool> =
                    stmt.query_row(params![account_id, id], |r| r.get(0))?;
                Ok((id.clone(), standing(revoked)))
            })
            .collect()
    }

    /// Revoke every row of the device, by its vault id and by its key, as the
    /// device in `told.revoked_by` had it revoked. Repeating it changes nothing,
    /// and a row that is revoked already keeps the revoker recorded on it.
    ///
    /// Nothing changes where the log has an op of the maker above
    /// `told.seen_seq` ([`Retold::Behind`]). That is read in the transaction
    /// that revokes. A device sends the op that withdraws a revocation before
    /// it asks for the reinstatement, so whichever of the two calls comes
    /// first, a withdrawal the relay has been told of stands.
    ///
    /// A device no row is of gets a revoked one, where its key is known: the
    /// backup may be older than its registration, and what keeps it from
    /// registering again is that row ([`Store::register_device`]).
    ///
    /// Returns [`StoreError::NotFound`] when no row is of the device and its key
    /// was not given.
    pub fn revoke_devices_again(
        &self,
        account_id: &str,
        told: &RetoldRevocation<'_>,
        now_ms: u64,
    ) -> Result<Retold, StoreError> {
        let mut conn = self.tx("store.revoke_devices_again");
        let tx = conn.transaction()?;
        let (account_h, stream_id) = told.log;
        let head: Option<i64> = tx.query_row(
            "SELECT MAX(seq) FROM (
                 SELECT h.max_seq AS seq FROM relay_frame_heads h
                 JOIN relay_frames f ON f.id = h.frame_id
                 WHERE f.account_h = ?1 AND f.stream_id = ?2 AND h.device_id = ?3
                 UNION ALL
                 SELECT evicted_through FROM relay_evicted
                 WHERE account_h = ?1 AND stream_id = ?2 AND device_id = ?3)",
            params![&account_h[..], &stream_id[..], &told.maker[..]],
            |r| r.get(0),
        )?;
        if head.is_some_and(|head| unsigned(head) > told.seen_seq) {
            return Ok(Retold::Behind);
        }
        let now = i64::try_from(now_ms).unwrap_or(i64::MAX);
        let signed_at = i64::try_from(told.revoked_by.at_ms).unwrap_or(i64::MAX);
        let ids: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT device_id FROM devices WHERE account_id = ?1 AND revoked = 0
                 AND (vault_device_id = ?2 OR device_pub_s = ?3)",
            )?;
            let rows = stmt.query_map(
                params![account_id, told.vault_device_id, told.device_pub_s],
                |r| r.get(0),
            )?;
            rows.collect::<Result<_, _>>()?
        };
        for id in &ids {
            tx.execute(
                "UPDATE devices SET revoked = 1, revoked_at_ms = ?2, revoked_by_key = ?3,
                 revoked_signed_at_ms = ?4 WHERE device_id = ?1",
                params![id, now, told.revoked_by.key, signed_at],
            )?;
            tx.execute("DELETE FROM push_tokens WHERE device_id = ?1", params![id])?;
        }
        let known = tx
            .query_row(
                "SELECT 1 FROM devices WHERE account_id = ?1 AND vault_device_id = ?2 LIMIT 1",
                params![account_id, told.vault_device_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !known {
            let Some(key) = told.device_pub_s else {
                return Err(StoreError::NotFound);
            };
            tx.execute(
                "INSERT INTO devices (device_id, account_id, device_pub_s, vault_device_id,
                     nickname, platform, created_at_ms, last_seen_at_ms, revoked,
                     revoked_at_ms, revoked_by_key, revoked_signed_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, 1, ?7, ?8, ?9)",
                params![
                    mint_id(now_ms),
                    account_id,
                    key,
                    told.vault_device_id,
                    UNREGISTERED.0,
                    UNREGISTERED.1,
                    now,
                    told.revoked_by.key,
                    signed_at
                ],
            )?;
        }
        tx.commit()?;
        Ok(Retold::Revoked(ids.len()))
    }
}

/// The standing of a device from the least `revoked` among its rows.
pub(super) const fn standing(revoked: Option<bool>) -> Standing {
    match revoked {
        None => Standing::Unknown,
        Some(false) => Standing::Active,
        Some(true) => Standing::Revoked,
    }
}
