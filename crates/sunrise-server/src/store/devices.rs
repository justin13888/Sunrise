//! The device rows, and the push tokens that cascade off them.
//!
//! `docs/06-server/api.md` describes what these rows return, and every
//! statement that registers, lists, touches or revokes one is here. Both lookup
//! shapes sit together because revocation needs both: the relay's own
//! `device_id`, minted at registration, and the `vault_device_id` that is the
//! only name a peer inside a vault can use.
//!
//! Push tokens are not a third concern. They are `ON DELETE CASCADE` children
//! of a device row, and they are deleted inside the same transaction that
//! revokes one, so the only code that writes them is code already holding the
//! device it is writing for.
//!
//! The table's later history — the `vault_device_id` column added to databases
//! that predate it, and the index over it, in migration 0002, and the
//! `revoked_by_key` and `revoked_signed_at_ms` columns reinstatement reads, in
//! migration 0009 — is in
//! [`super::migrations`], because every schema change now goes through that
//! numbered list.

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::{mint_id, unsigned, Store, StoreError};

/// The `devices` table, its by-account index, and the `push_tokens` rows that
/// cascade off it.
///
/// Part of migration 0001, and therefore frozen: a change to these tables is a
/// new migration in [`super::migrations`], never an edit here, because a
/// database that already ran 0001 never runs it again.
pub(super) const SCHEMA: &str = r"
CREATE TABLE IF NOT EXISTS devices (
    device_id       TEXT PRIMARY KEY,
    account_id      TEXT NOT NULL REFERENCES accounts(account_id) ON DELETE CASCADE,
    device_pub_s    TEXT NOT NULL,
    device_pub_d    TEXT,
    device_cert     TEXT,
    vault_device_id TEXT,
    nickname        TEXT NOT NULL,
    platform        TEXT NOT NULL,
    app_version     TEXT,
    created_at_ms   INTEGER NOT NULL,
    last_seen_at_ms INTEGER NOT NULL,
    revoked         INTEGER NOT NULL DEFAULT 0,
    revoked_at_ms   INTEGER
);
CREATE INDEX IF NOT EXISTS devices_by_account ON devices(account_id);

CREATE TABLE IF NOT EXISTS push_tokens (
    device_id     TEXT NOT NULL REFERENCES devices(device_id) ON DELETE CASCADE,
    platform      TEXT NOT NULL,
    token         TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (device_id, platform)
);";

/// A device row, matching `DeviceMeta` in `docs/06-server/api.md`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Device {
    /// Crockford base-32 of 16 bytes.
    pub device_id: String,
    /// Owning account.
    #[serde(skip)]
    pub account_id: String,
    /// The id this device answers to *inside the vault*, Crockford base-32 of
    /// 16 bytes, when the device supplied one at registration.
    ///
    /// This is the only name a vault can use for a peer: a `device_revoke` op
    /// carries the vault id and no device knows any peer's relay ULID. Without
    /// it a revocation is inexpressible against this API — see
    /// `docs/06-server/api.md` §Revocation.
    pub vault_device_id: Option<String>,
    /// Device Ed25519 signing key, base64url no-pad. Verifies
    /// `X-Sunrise-Device-Sig`.
    pub device_pub_s: String,
    /// Device X25519 key, base64url no-pad.
    pub device_pub_d: Option<String>,
    /// User-visible name.
    pub nickname: String,
    /// `ios` / `android` / `macos` / `windows` / `linux` / `web`.
    pub platform: String,
    /// Reported app version.
    pub app_version: Option<String>,
    /// Registration time, ms since epoch.
    pub created_at_ms: u64,
    /// Last authenticated request, ms since epoch.
    pub last_seen_at_ms: u64,
    /// Whether the device has been revoked.
    pub revoked: bool,
    /// Revocation time, ms since epoch.
    pub revoked_at_ms: Option<u64>,
}

/// What [`Store::reinstate_devices_by_vault_id`] found.
///
/// "No row carries that vault id" is not an arm: it is
/// [`StoreError::NotFound`], as it is for every other lookup here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reinstatement {
    /// The caller was the recorded revoker of this many rows, and they are
    /// active again.
    Reinstated(usize),
    /// No row was revoked by the caller and at least one row carrying the
    /// vault id is active: the relay already accepts the device. A retry of a
    /// reinstatement that landed answers this.
    AlreadyActive,
    /// Every row carrying the vault id is revoked, and none by the caller:
    /// another device revoked it, or nobody recorded did (an unsigned revoke,
    /// or one from before the relay recorded revokers).
    NotRevoker,
    /// The caller did revoke the rows that are still revoked, but signed that
    /// revocation no earlier than it signed this reinstatement. A replayed
    /// reinstatement, captured before the revoker revoked the device again,
    /// lands here and stays here. So does a genuine one signed in the same
    /// second as its revoke, and that one succeeds when it is signed again.
    PredatesRevocation,
}

/// A device's signature on a revoke or a reinstatement, as the relay verified
/// it: the key that signed, and the `Date` the signature covered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignedBy<'a> {
    /// The signing device's Ed25519 key (`device_pub_s`).
    pub key: &'a str,
    /// The signed `Date`, in milliseconds, on the signer's own clock.
    pub at_ms: u64,
}

/// Fields `POST /api/v1/devices` supplies.
#[derive(Debug, Clone)]
pub struct NewDevice {
    /// Ed25519 signing key, base64url no-pad.
    pub device_pub_s: String,
    /// The device's vault-side id, Crockford base-32 of 16 bytes.
    pub vault_device_id: Option<String>,
    /// X25519 key, base64url no-pad.
    pub device_pub_d: Option<String>,
    /// Self-signed device certificate, opaque to the server.
    pub device_cert: Option<String>,
    /// User-visible name.
    pub nickname: String,
    /// Platform tag.
    pub platform: String,
    /// Reported app version.
    pub app_version: Option<String>,
}

impl Store {
    /// Register a device under an account.
    ///
    /// A device registering again with the same key is a second row rather
    /// than an error, which is what lets a client run the bootstrap on every
    /// start — **unless a revoked row of this account carries the same
    /// `device_pub_s`, or the same `vault_device_id`**. That is
    /// [`StoreError::DeviceRevoked`], and nothing is written (#1300).
    ///
    /// The route rides the bootstrap exemption and asks only for a bearer, so
    /// without the check a revoked device still holding one registers its key
    /// again and signs under the fresh active row, and the revocation no
    /// longer holds at the relay. Either field is enough to refuse: the key is
    /// what the relay verifies, and the vault id is the name every
    /// revocation and reinstatement is addressed by, so a fresh key under a
    /// revoked vault id is the same device trying again. The way back is the
    /// revoker's reinstatement ([`Self::reinstate_devices_by_vault_id`],
    /// ADR-0056 §5), which leaves no revoked row behind, or pairing again,
    /// which mints a new key and a new vault id.
    ///
    /// The check and the insert share one transaction on the one connection,
    /// so no revoke lands between them.
    pub fn register_device(
        &self,
        account_id: &str,
        new: &NewDevice,
        now_ms: u64,
    ) -> Result<Device, StoreError> {
        let device_id = mint_id(now_ms);
        let mut conn = self.tx("store.register_device");
        let tx = conn.transaction()?;
        // `vault_device_id = NULL` is never true, so a registration without
        // one is checked on its key alone.
        let revoked: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM devices \
             WHERE account_id = ?1 AND revoked = 1 \
             AND (device_pub_s = ?2 OR vault_device_id = ?3))",
            params![account_id, new.device_pub_s, new.vault_device_id],
            |r| r.get(0),
        )?;
        if revoked {
            return Err(StoreError::DeviceRevoked);
        }
        tx.execute(
            "INSERT INTO devices (device_id, account_id, device_pub_s, device_pub_d, device_cert, \
             vault_device_id, nickname, platform, app_version, created_at_ms, last_seen_at_ms, \
             revoked) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10, 0)",
            params![
                device_id,
                account_id,
                new.device_pub_s,
                new.device_pub_d,
                new.device_cert,
                new.vault_device_id,
                new.nickname,
                new.platform,
                new.app_version,
                i64::try_from(now_ms).unwrap_or(i64::MAX),
            ],
        )?;
        tx.commit()?;
        Ok(Device {
            device_id,
            account_id: account_id.to_string(),
            device_pub_s: new.device_pub_s.clone(),
            device_pub_d: new.device_pub_d.clone(),
            vault_device_id: new.vault_device_id.clone(),
            nickname: new.nickname.clone(),
            platform: new.platform.clone(),
            app_version: new.app_version.clone(),
            created_at_ms: now_ms,
            last_seen_at_ms: now_ms,
            revoked: false,
            revoked_at_ms: None,
        })
    }

    /// Every device on an account, revoked ones included (the API's
    /// `DeviceMeta` carries a `revoked` flag, so the row survives revocation).
    pub fn list_devices(&self, account_id: &str) -> Result<Vec<Device>, StoreError> {
        let conn = self.tx("store.list_devices");
        let mut stmt = conn.prepare(
            "SELECT device_id, account_id, device_pub_s, device_pub_d, vault_device_id, \
             nickname, platform, app_version, created_at_ms, last_seen_at_ms, revoked, \
             revoked_at_ms \
             FROM devices WHERE account_id = ?1 ORDER BY created_at_ms, device_id",
        )?;
        let rows = stmt.query_map(params![account_id], row_to_device)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Count of devices that can still act on the account.
    pub fn active_device_count(&self, account_id: &str) -> Result<u32, StoreError> {
        let conn = self.tx("store.active_device_count");
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM devices WHERE account_id = ?1 AND revoked = 0",
            params![account_id],
            |r| r.get(0),
        )?;
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    }

    /// Fetch a device *if it belongs to this account and is not revoked*.
    ///
    /// The account filter is in the SQL rather than checked afterwards: a
    /// lookup by device id alone, compared later, is the shape that leaks
    /// another account's device metadata when the comparison is forgotten.
    pub fn active_device(
        &self,
        account_id: &str,
        device_id: &str,
    ) -> Result<Option<Device>, StoreError> {
        let conn = self.tx("store.active_device");
        Ok(conn
            .query_row(
                "SELECT device_id, account_id, device_pub_s, device_pub_d, vault_device_id, \
                 nickname, platform, app_version, created_at_ms, last_seen_at_ms, revoked, \
                 revoked_at_ms \
                 FROM devices WHERE account_id = ?1 AND device_id = ?2 AND revoked = 0",
                params![account_id, device_id],
                row_to_device,
            )
            .optional()?)
    }

    /// Revoke a device and drop its push tokens, in one transaction.
    ///
    /// Returns [`StoreError::NotFound`] when the device is not an active device
    /// of this account — a second revoke, or a revoke aimed at someone else's
    /// device, both land here.
    pub fn revoke_device(
        &self,
        account_id: &str,
        device_id: &str,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let mut conn = self.tx("store.revoke_device");
        let tx = conn.transaction()?;
        let changed = tx.execute(
            "UPDATE devices SET revoked = 1, revoked_at_ms = ?3 \
             WHERE account_id = ?1 AND device_id = ?2 AND revoked = 0",
            params![
                account_id,
                device_id,
                i64::try_from(now_ms).unwrap_or(i64::MAX)
            ],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        tx.execute(
            "DELETE FROM push_tokens WHERE device_id = ?1",
            params![device_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Revoke every active device row carrying `vault_device_id`, and drop
    /// their push tokens, in one transaction.
    ///
    /// This is the route a vault can actually reach. `revoke_device` above
    /// names the relay's own ULID, minted here at registration and never
    /// carried back into the vault; a `device_revoke` op names a 16-byte
    /// vault-side id and no device holds any peer's ULID, so a revocation had
    /// no expressible target until this existed.
    ///
    /// *Every* matching row rather than one, because a device re-registering
    /// with the same keys is a second row rather than an error
    /// (`docs/06-server/api.md`), and every one of those rows is the device the
    /// caller is revoking. Revoking one and leaving the others would leave the
    /// device authenticating under a row the caller has no way to name.
    ///
    /// `revoked_by_key` is the Ed25519 signing key (`device_pub_s`) of the
    /// device whose signature the request carried, and is written on every
    /// row this revokes: it is the one key
    /// [`Store::reinstate_devices_by_vault_id`] will later accept a
    /// reinstatement from (ADR-0056 §5). The key rather than the relay's row
    /// id, because a client re-registers on every start and gets a new row id
    /// each time, while its key stays; and only the holder of the private key
    /// can sign as it. `None`, for an unsigned request, records nobody, and
    /// such a row cannot be reinstated.
    ///
    /// The signed `Date` is recorded beside the key (`revoked_signed_at_ms`),
    /// and a reinstatement must be signed strictly later on the same device's
    /// clock. That is what stops a captured reinstatement, replayed inside the
    /// signature's ±300 s window, from undoing a revocation the revoker made
    /// after it.
    ///
    /// Returns [`StoreError::NotFound`] when no active row on this account
    /// carries that vault id — a second revoke, a device that never registered
    /// its vault id, and one aimed at another account's device all land here.
    pub fn revoke_devices_by_vault_id(
        &self,
        account_id: &str,
        vault_device_id: &str,
        revoked_by: Option<SignedBy<'_>>,
        now_ms: u64,
    ) -> Result<usize, StoreError> {
        let mut conn = self.tx("store.revoke_devices_by_vault_id");
        let tx = conn.transaction()?;
        // Collected before the update, because afterwards the predicate that
        // selects them no longer holds and the push tokens would survive.
        let ids: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT device_id FROM devices \
                 WHERE account_id = ?1 AND vault_device_id = ?2 AND revoked = 0",
            )?;
            let rows = stmt.query_map(params![account_id, vault_device_id], |r| r.get(0))?;
            rows.collect::<Result<_, _>>()?
        };
        if ids.is_empty() {
            return Err(StoreError::NotFound);
        }
        tx.execute(
            "UPDATE devices SET revoked = 1, revoked_at_ms = ?3, revoked_by_key = ?4, \
             revoked_signed_at_ms = ?5 \
             WHERE account_id = ?1 AND vault_device_id = ?2 AND revoked = 0",
            params![
                account_id,
                vault_device_id,
                i64::try_from(now_ms).unwrap_or(i64::MAX),
                revoked_by.map(|s| s.key),
                revoked_by.map(|s| i64::try_from(s.at_ms).unwrap_or(i64::MAX)),
            ],
        )?;
        for id in &ids {
            tx.execute("DELETE FROM push_tokens WHERE device_id = ?1", params![id])?;
        }
        tx.commit()?;
        Ok(ids.len())
    }

    /// Reinstate the rows carrying `vault_device_id` that the device signing
    /// as `caller` revoked, on that device's word (ADR-0056 §5).
    ///
    /// Only a row whose recorded `revoked_by_key` is the caller's key is
    /// touched: a device that let any account device reinstate any other would
    /// be the third-party un-revoke ADR-0056 §3 rejects. A reinstated row is
    /// active again with `revoked_at_ms`, `revoked_by_key` and
    /// `revoked_signed_at_ms` cleared, so a later revoke records its own
    /// author. Push tokens the revocation deleted are not restored; the device
    /// files them again on its next session.
    ///
    /// The reinstatement must be signed strictly after the revocation it
    /// undoes, both on the caller's clock. Where any row the caller revoked
    /// was revoked under a signed `Date` at or after `caller.at_ms`, nothing
    /// changes and the answer is [`Reinstatement::PredatesRevocation`]: a
    /// reinstatement captured before the revoker revoked the device again
    /// cannot be replayed to undo that later revocation. All or nothing, so a
    /// replay cannot reinstate the older rows and leave only the newest
    /// revoked.
    ///
    /// The answer is idempotent: once the caller's rows are active, asking
    /// again is [`Reinstatement::AlreadyActive`] rather than a refusal, so a
    /// client that lost the first reply can retry until it hears one.
    ///
    /// Returns [`StoreError::NotFound`] when no row on this account carries
    /// the vault id at all.
    pub fn reinstate_devices_by_vault_id(
        &self,
        account_id: &str,
        vault_device_id: &str,
        caller: SignedBy<'_>,
    ) -> Result<Reinstatement, StoreError> {
        let mut conn = self.tx("store.reinstate_devices_by_vault_id");
        let tx = conn.transaction()?;
        let signed_at = i64::try_from(caller.at_ms).unwrap_or(i64::MAX);
        // A recorded key with no recorded date cannot occur (the revoke writes
        // both), and is counted as later than any reinstatement rather than
        // earlier, so the gap fails closed.
        let later: i64 = tx.query_row(
            "SELECT COUNT(*) FROM devices \
             WHERE account_id = ?1 AND vault_device_id = ?2 AND revoked = 1 \
             AND revoked_by_key = ?3 \
             AND (revoked_signed_at_ms IS NULL OR revoked_signed_at_ms >= ?4)",
            params![account_id, vault_device_id, caller.key, signed_at],
            |r| r.get(0),
        )?;
        if later > 0 {
            return Ok(Reinstatement::PredatesRevocation);
        }
        let changed = tx.execute(
            "UPDATE devices SET revoked = 0, revoked_at_ms = NULL, revoked_by_key = NULL, \
             revoked_signed_at_ms = NULL \
             WHERE account_id = ?1 AND vault_device_id = ?2 AND revoked = 1 AND revoked_by_key = ?3",
            params![account_id, vault_device_id, caller.key],
        )?;
        let outcome = if changed > 0 {
            Reinstatement::Reinstated(changed)
        } else {
            let (active, revoked): (i64, i64) = tx.query_row(
                "SELECT COALESCE(SUM(revoked = 0), 0), COALESCE(SUM(revoked = 1), 0) \
                 FROM devices WHERE account_id = ?1 AND vault_device_id = ?2",
                params![account_id, vault_device_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if active > 0 {
                Reinstatement::AlreadyActive
            } else if revoked > 0 {
                Reinstatement::NotRevoker
            } else {
                return Err(StoreError::NotFound);
            }
        };
        tx.commit()?;
        Ok(outcome)
    }

    /// Set the nickname of every active row on this account that carries
    /// `device_pub_s`, and return how many changed.
    ///
    /// Keyed on the signing key rather than one relay row id, for the reason
    /// [`Self::revoke_devices_by_vault_id`] names every row of a vault id: a
    /// device registering again is a second row rather than an error, and
    /// every one of those rows is the device being renamed. The key rather
    /// than the vault id, because a device that registered without a vault id
    /// still has one, and only the holder of its private half can sign as it.
    ///
    /// Revoked rows keep the name they were revoked under: the account's
    /// device list then shows a revoked device as the user knew it.
    ///
    /// Returns [`StoreError::NotFound`] when no active row on this account
    /// carries the key.
    pub fn rename_device(
        &self,
        account_id: &str,
        device_pub_s: &str,
        nickname: &str,
    ) -> Result<usize, StoreError> {
        let conn = self.tx("store.rename_device");
        let changed = conn.execute(
            "UPDATE devices SET nickname = ?3 \
             WHERE account_id = ?1 AND device_pub_s = ?2 AND revoked = 0",
            params![account_id, device_pub_s, nickname],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound);
        }
        Ok(changed)
    }

    /// Record the last time a device made an authenticated request.
    pub fn touch_device(&self, device_id: &str, now_ms: u64) -> Result<(), StoreError> {
        let conn = self.tx("store.touch_device");
        conn.execute(
            "UPDATE devices SET last_seen_at_ms = ?2 WHERE device_id = ?1",
            params![device_id, i64::try_from(now_ms).unwrap_or(i64::MAX)],
        )?;
        Ok(())
    }

    /// Store (or replace) a device's push token for one provider.
    pub fn upsert_push_token(
        &self,
        device_id: &str,
        platform: &str,
        token: &str,
        now_ms: u64,
    ) -> Result<(), StoreError> {
        let conn = self.tx("store.upsert_push_token");
        conn.execute(
            "INSERT INTO push_tokens (device_id, platform, token, updated_at_ms) \
             VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(device_id, platform) DO UPDATE SET token = ?3, updated_at_ms = ?4",
            params![
                device_id,
                platform,
                token,
                i64::try_from(now_ms).unwrap_or(i64::MAX)
            ],
        )?;
        Ok(())
    }

    /// Every push token registered for a device, as `(platform, token)`.
    pub fn push_tokens(&self, device_id: &str) -> Result<Vec<(String, String)>, StoreError> {
        let conn = self.tx("store.push_tokens");
        let mut stmt = conn.prepare(
            "SELECT platform, token FROM push_tokens WHERE device_id = ?1 ORDER BY platform",
        )?;
        let rows = stmt.query_map(params![device_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Every active device of `account_id` holding a `platform` token, as
    /// `(device_id, token)`, ordered by device id.
    ///
    /// The `revoked = 0` filter is in the SQL even though revocation deletes
    /// the tokens in the same transaction: a revoked device must never be
    /// woken, and that should not rest on one statement elsewhere.
    pub fn push_targets(
        &self,
        account_id: &str,
        platform: &str,
    ) -> Result<Vec<(String, String)>, StoreError> {
        let conn = self.tx("store.push_targets");
        let mut stmt = conn.prepare(
            "SELECT d.device_id, p.token FROM devices d \
             JOIN push_tokens p ON p.device_id = d.device_id \
             WHERE d.account_id = ?1 AND d.revoked = 0 AND p.platform = ?2 \
             ORDER BY d.device_id",
        )?;
        let rows = stmt.query_map(params![account_id, platform], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// The `platform` token of one active device, if it holds one.
    pub fn push_target(
        &self,
        device_id: &str,
        platform: &str,
    ) -> Result<Option<String>, StoreError> {
        let conn = self.tx("store.push_target");
        Ok(conn
            .query_row(
                "SELECT p.token FROM push_tokens p \
                 JOIN devices d ON d.device_id = p.device_id \
                 WHERE p.device_id = ?1 AND p.platform = ?2 AND d.revoked = 0",
                params![device_id, platform],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Delete a device's `platform` token, but only while it is still `token`.
    ///
    /// The provider said this token is dead. The device may have registered a
    /// new one between the send and this call, and deleting by key alone would
    /// throw the working replacement away. Returns whether a row went.
    pub fn delete_push_token(
        &self,
        device_id: &str,
        platform: &str,
        token: &str,
    ) -> Result<bool, StoreError> {
        let conn = self.tx("store.delete_push_token");
        let n = conn.execute(
            "DELETE FROM push_tokens WHERE device_id = ?1 AND platform = ?2 AND token = ?3",
            params![device_id, platform, token],
        )?;
        Ok(n > 0)
    }
}

fn row_to_device(r: &rusqlite::Row<'_>) -> Result<Device, rusqlite::Error> {
    Ok(Device {
        device_id: r.get(0)?,
        account_id: r.get(1)?,
        device_pub_s: r.get(2)?,
        device_pub_d: r.get(3)?,
        vault_device_id: r.get(4)?,
        nickname: r.get(5)?,
        platform: r.get(6)?,
        app_version: r.get(7)?,
        created_at_ms: unsigned(r.get::<_, i64>(8)?),
        last_seen_at_ms: unsigned(r.get::<_, i64>(9)?),
        revoked: r.get::<_, i64>(10)? != 0,
        revoked_at_ms: r.get::<_, Option<i64>>(11)?.map(unsigned),
    })
}
