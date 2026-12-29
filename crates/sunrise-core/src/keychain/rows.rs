//! The keychain's row layer: one function per table write, one struct and one
//! loader per table read.
//!
//! Every `INSERT` and every `SELECT` the keychain issues is here, and nothing
//! here does anything else — the statement text, the column order and the
//! blob-to-value decoding live together, so a schema migration has one file to
//! agree with. The two row structs are the boundary: they carry a row as the
//! rest of the module wants it, already checked for length, and they are the
//! only reason anything outside this file knows a column name.
//!
//! Stream-key wrapping happens here rather than in [`super::crypto`] because
//! the wrap is part of writing the row: a Stream key is wrapped by
//! `sunrise_crypto::wrap_stream_key`, which binds `(stream_id, epoch)` itself
//! and needs no AAD of ours.

use super::{Identity, KeySource, KeychainError, RngAdapter};
use crate::bytes::{to16, to32};
use crate::config::Rng;
use rusqlite::{params, OptionalExtension};
use sunrise_crypto::{stream_key_id, wrap_stream_key, StreamKey, VaultRootKey};
use sunrise_storage::backup::replaced::ReplacedKey;
use sunrise_storage::Db;

/// Write the account identity row.
///
/// `minted_by` names the device this vault will let hold `ID_D_priv`. It is
/// `Some` on the three paths that legitimately have the key in hand — a
/// founding vault, a pre-0017 vault being adopted, and a vault seeded from an
/// **opened recovery blob** — and `None` when the identity arrived in a
/// `PairingPayload`, which does not carry the key at all. It is what lets
/// [`unwrap_identity`](super::crypto::unwrap_identity) tell "this row holds the
/// only copy of `ID_D_priv`" from "this row holds a copy this device should not
/// have", which migration 0018 could not and 0019 backfills.
///
/// The column is named for the founding case because that was the only one
/// when it was added. `docs/03-crypto/key-rotation.md` §Revocation already
/// states the wider rule it encodes: *the device that created the account, and
/// any device restored from the recovery code, hold `ID_D_priv`.*
///
/// `created_at_ms` comes off the identity rather than from a clock the caller
/// passes. On a recovering vault the two differ and only one is right: field 6
/// of the recovery blob is the **account's** creation time
/// (`docs/03-crypto/recovery.md` §Recovery blob construction), and stamping
/// "now" here would make a blob re-sealed after a recovery disagree with the
/// one that produced it.
pub(super) fn insert_identity_row(
    tx: &rusqlite::Transaction<'_>,
    identity: &Identity,
    wrapped: &(Vec<u8>, Vec<u8>),
    minted_by: Option<&[u8; 16]>,
    genesis: ([u8; 16], [u8; 32]),
) -> rusqlite::Result<()> {
    // `genesis_identity_id` and `genesis_id_s_pub` are written here and never
    // again. Migration 0022
    // backfills it on a vault that already had a row; a vault created after
    // 0022 gets no backfill, so leaving it out here would give every new vault
    // a NULL anchor and no fold at all.
    //
    // On the founding and legacy-adoption paths the identity being inserted
    // *is* the genesis, so this is exact. On the **pairing** path it is not,
    // and knowingly: `PairingPayload` carries the identity in force and has no
    // field for the account's first one, so a device paired from an account
    // that has already rotated records its anchor as whatever it joined at.
    // That is a real divergence — two replicas of one account would fold from
    // different starts — and closing it is a wire change to the payload rather
    // than a line here, and `genesis` is that line: the caller supplies the
    // anchor rather than this function assuming the identity being inserted is
    // it. On the founding and legacy-adoption paths it is, and the caller says
    // so; on the **pairing** path it is whatever the sponsor's payload carried
    // (fields 10 and 11), which is the sponsor's own anchor and therefore the
    // account's.
    //
    // The key is stored beside the id because the fold needs both: it walks
    // genesis -> head checking each link's `prev_sig` under the *previous*
    // link's `ID_S_pub`, and after the first rotation `id_s_pub` below is the
    // successor's. See migration 0023.
    tx.execute(
        "INSERT OR IGNORE INTO identity
         (id, identity_id, id_s_pub, id_d_pub, id_s_priv_wrapped, id_d_priv_wrapped,
          created_at_ms, minted_by_device_id, genesis_identity_id,
          genesis_id_s_pub)
         VALUES (1, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            &identity.identity_id[..],
            &identity.signing.public_bytes()[..],
            &identity.dh_pub[..],
            wrapped.0,
            wrapped.1,
            identity.created_at_ms,
            minted_by.map(|d| d.to_vec()),
            &genesis.0[..],
            &genesis.1[..],
        ],
    )?;
    Ok(())
}

pub(super) fn insert_local_identity_row(
    tx: &rusqlite::Transaction<'_>,
    device_id: &[u8; 16],
    wrapped_signing: &[u8],
    wrapped_dh: &[u8],
    cert_blob: &[u8],
    now_ms: u64,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO local_identity
         (id, device_id, signing_secret_wrapped, dh_secret_wrapped, cert_blob, created_at_ms)
         VALUES (1, ?, ?, ?, ?, ?)",
        params![
            &device_id[..],
            wrapped_signing,
            wrapped_dh,
            cert_blob,
            now_ms
        ],
    )?;
    Ok(())
}

pub(super) fn insert_device_row(
    tx: &rusqlite::Transaction<'_>,
    device_id: &[u8; 16],
    cert_blob: &[u8],
    nickname: &str,
    platform: &str,
    identity_id: &[u8; 16],
    d_d_pub: &[u8; 32],
    now_ms: u64,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO devices
         (device_id, cert_blob, nickname, platform, created_at_ms,
          identity_id, d_d_pub)
         VALUES (?, ?, ?, ?, ?, ?, ?)",
        params![
            &device_id[..],
            cert_blob,
            nickname,
            platform,
            now_ms,
            &identity_id[..],
            &d_d_pub[..],
        ],
    )?;
    Ok(())
}

/// Wrap and store one Stream key, and for a [`KeySource::Envelope`] key record
/// the device that sealed it in `stream_key_holders`. Returns `true` if the key
/// row was new; the sender row does not count.
pub(super) fn insert_stream_key_row(
    tx: &rusqlite::Transaction<'_>,
    vault_root: &VaultRootKey,
    stream_id: &[u8; 16],
    epoch: u32,
    key: &StreamKey,
    source: KeySource,
    rng: &dyn Rng,
    now_ms: u64,
) -> rusqlite::Result<bool> {
    let mut adapter = RngAdapter(rng);
    // A failed wrap is an error, not `Ok(false)`.
    //
    // `wrap_stream_key` can only fail on an AEAD size error, which a 32-byte
    // key cannot produce — but `false` is this function's way of saying **"the
    // row was not new"**, i.e. "we already had this key", and it is returned on
    // the ordinary idempotent-reinsert path too, so no caller could tell the
    // two apart. Each of the three read it the wrong way:
    // `absorb_stream_key` skipped the cache update *and* told its caller not to
    // drain `deferred_ops`, dropping a key that had just arrived in a
    // `key_envelope` and expiring every op it would have opened;
    // `mint_epoch` discarded the value entirely and returned a key that was
    // never persisted, sealing ops under something that vanishes at next open;
    // `create` and `adopt_legacy_vault` silently failed to import.
    let wrapped = wrap_stream_key(vault_root, key, stream_id, epoch, &mut adapter)
        .map_err(|_| super::sqlite_from(KeychainError::WrapFailed("a stream key")))?;
    let key_id = stream_key_id(key);
    tx.execute(
        "INSERT OR IGNORE INTO stream_keys
         (stream_id, epoch, key_id, wrapped, source, created_at_ms)
         VALUES (?, ?, ?, ?, ?, ?)",
        params![
            &stream_id[..],
            epoch,
            &key_id[..],
            wrapped,
            source.as_str(),
            now_ms
        ],
    )?;
    // Read before the sender row below, whose own `changes()` would replace it.
    let new_key = tx.changes() > 0;
    // Recorded whether or not the key was new. A second device sealing a key
    // this device already holds proves that device holds it too, and
    // `WRITABLE_KEY` asks whether *any* read-bounded device does.
    if let KeySource::Envelope { sender } | KeySource::Bundle { publisher: sender } = source {
        insert_holder_row(tx, stream_id, epoch, &key_id, &sender, &sender)?;
    }
    Ok(new_key)
}

/// Store a Stream key of the file a restore replaced (ADR-0079), and the
/// devices known to hold it, as that file had them. Both vaults are under the
/// one root, so the wrap is kept as it is.
pub(super) fn insert_replaced_key(
    tx: &rusqlite::Transaction<'_>,
    key: &ReplacedKey,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO stream_keys
         (stream_id, epoch, key_id, wrapped, source, created_at_ms)
         VALUES (?, ?, ?, ?, ?, ?)",
        params![
            &key.stream_id[..],
            key.epoch,
            key.key_id,
            key.wrapped,
            key.source,
            key.created_at_ms
        ],
    )?;
    for (holder, named_by) in &key.holders {
        insert_holder_row(tx, &key.stream_id, key.epoch, &key.key_id, holder, named_by)?;
    }
    for (made_by, named_by, known_from) in &key.origins {
        insert_origin_row(
            tx,
            (&key.stream_id, key.epoch, &key.key_id),
            made_by,
            named_by,
            *known_from,
        )?;
    }
    for r in &key.revocations {
        tx.execute(
            "INSERT OR IGNORE INTO stream_key_revocations
                 (stream_id, epoch, key_id, named_by, device_id, revoked_by,
                  by_identity, op_hlc_ms, op_hlc_logical)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                &key.stream_id[..],
                key.epoch,
                key.key_id,
                r.named_by,
                r.device_id,
                r.revoked_by,
                r.by_identity,
                r.op_hlc.0,
                r.op_hlc.1
            ],
        )?;
    }
    for (named_by, identity) in &key.identities {
        insert_identity_name(
            tx,
            (&key.stream_id, key.epoch, &key.key_id),
            named_by,
            identity,
        )?;
    }
    Ok(())
}

/// Store that `named_by` says the key goes with the account identity `identity`.
pub(super) fn insert_identity_name(
    tx: &rusqlite::Transaction<'_>,
    (stream_id, epoch, key_id): (&[u8; 16], u32, &[u8]),
    named_by: &[u8],
    identity: &[u8],
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO stream_key_identities
             (stream_id, epoch, key_id, named_by, identity_id)
         VALUES (?, ?, ?, ?, ?)",
        params![&stream_id[..], epoch, key_id, named_by, identity],
    )?;
    Ok(())
}

/// Store that `named_by` says `holder` has the key.
pub(super) fn insert_holder_row(
    tx: &rusqlite::Transaction<'_>,
    stream_id: &[u8; 16],
    epoch: u32,
    key_id: &[u8],
    holder: &[u8],
    named_by: &[u8],
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO stream_key_holders
         (stream_id, epoch, key_id, holder_device_id, named_by)
         VALUES (?, ?, ?, ?, ?)",
        params![&stream_id[..], epoch, key_id, holder, named_by],
    )?;
    Ok(())
}

/// Store that `named_by` says `made_by` made the key. What it said of who holds
/// the key is then complete once everything it wrote to the vault-meta stream up
/// to `known_from` is here; 0 where the envelope that says so said that too.
pub(super) fn insert_origin_row(
    tx: &rusqlite::Transaction<'_>,
    (stream_id, epoch, key_id): (&[u8; 16], u32, &[u8]),
    made_by: &[u8],
    named_by: &[u8],
    known_from: u64,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO stream_key_origins
             (stream_id, epoch, key_id, made_by, named_by, known_from_seq)
         VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT DO UPDATE SET
            known_from_seq = MIN(known_from_seq, excluded.known_from_seq)",
        params![&stream_id[..], epoch, key_id, made_by, named_by, known_from],
    )?;
    Ok(())
}

/// `(device_id, signing_secret_wrapped, dh_secret_wrapped, cert_blob)`.
pub(super) struct IdentityRow {
    pub(super) device_id: [u8; 16],
    pub(super) signing_wrapped: Vec<u8>,
    pub(super) dh_wrapped: Option<Vec<u8>>,
    pub(super) cert_blob: Vec<u8>,
}

pub(super) struct AccountIdentityRow {
    pub(super) identity_id: [u8; 16],
    pub(super) id_s_pub: [u8; 32],
    pub(super) id_d_pub: [u8; 32],
    pub(super) id_s_priv_wrapped: Vec<u8>,
    pub(super) id_d_priv_wrapped: Vec<u8>,
    /// The device that minted this identity, or `None` when it was adopted
    /// from a `PairingPayload`. Migration 0019 backfills it from
    /// `stream_keys.source`; see that file for why that is a proof and not a
    /// guess.
    pub(super) minted_by_device_id: Option<[u8; 16]>,
    /// When this identity was minted, ms since the epoch.
    pub(super) created_at_ms: u64,
}

pub(super) fn load_identity_row(db: &Db) -> Result<Option<IdentityRow>, KeychainError> {
    let row = db
        .conn()
        .query_row(
            "SELECT device_id, signing_secret_wrapped, dh_secret_wrapped, cert_blob
             FROM local_identity WHERE id = 1",
            [],
            |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, Vec<u8>>(1)?,
                    r.get::<_, Option<Vec<u8>>>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
                ))
            },
        )
        .optional()?;
    row.map(|(d, s, dh, c)| {
        Ok(IdentityRow {
            device_id: to16(&d).ok_or(KeychainError::CorruptRow("local_identity.device_id"))?,
            signing_wrapped: s,
            dh_wrapped: dh,
            cert_blob: c,
        })
    })
    .transpose()
}

pub(super) fn load_account_identity_row(
    db: &Db,
) -> Result<Option<AccountIdentityRow>, KeychainError> {
    let row = db
        .conn()
        .query_row(
            "SELECT identity_id, id_s_pub, id_d_pub, id_s_priv_wrapped, id_d_priv_wrapped,
                    minted_by_device_id, created_at_ms
             FROM identity WHERE id = 1",
            [],
            |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, Vec<u8>>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
                    r.get::<_, Vec<u8>>(4)?,
                    r.get::<_, Option<Vec<u8>>>(5)?,
                    r.get::<_, i64>(6)?,
                ))
            },
        )
        .optional()?;
    row.map(|(id, sp, dp, sw, dw, mb, created_at_ms)| {
        Ok(AccountIdentityRow {
            identity_id: to16(&id).ok_or(KeychainError::CorruptRow("identity.identity_id"))?,
            id_s_pub: to32(&sp).ok_or(KeychainError::CorruptRow("identity.id_s_pub"))?,
            id_d_pub: to32(&dp).ok_or(KeychainError::CorruptRow("identity.id_d_pub"))?,
            id_s_priv_wrapped: sw,
            id_d_priv_wrapped: dw,
            // A malformed blob reads as "not this device", which withholds the
            // key rather than granting it. Every other short blob in this
            // loader is a `CorruptRow`, because every other one names something
            // the vault cannot work without.
            minted_by_device_id: mb.as_deref().and_then(to16),
            // **A documented fail-open.** A negative `created_at_ms` reads as
            // `0`, and that value is carried into field 6 of the recovery blob
            // and into every successor identity across a rotation. It stays a
            // clamp because the field is descriptive — nothing keys, sorts or
            // verifies on it — and `0` is visibly wrong where a refusal would be
            // a vault that will not open.
            created_at_ms: u64::try_from(created_at_ms).unwrap_or(0),
        })
    })
    .transpose()
}
