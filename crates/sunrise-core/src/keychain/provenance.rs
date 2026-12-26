//! Who else holds a Stream key, and which key at an epoch this device stands
//! behind: what every path that sends a key on has to ask first.
//!
//! A key this device passes on arrives under this device's name. Without more,
//! a key a revoked device planted here would reach the next device as an honest
//! one, and that device would write under it (issue #1550, ADR-0041
//! §Decision 4). So a key travels one of two ways:
//!
//! * **With its provenance.** A `key_envelope` names the devices known to hold
//!   the key ([`Keychain::key_holders_tx`]), and the recipient records them
//!   ([`Keychain::record_key_holders`]) as if each had delivered it.
//! * **Only where it cannot be written under.** A pairing grant has no field
//!   for a holder, so what it carries at and above the epoch the joiner writes
//!   under is this device's own choice ([`Keychain::pairing_stream_keys_tx`]). The key bundle leaves out every
//!   key a read-bounded device delivered
//!   ([`Keychain::writable_stream_keys_tx`]).

use rusqlite::{params, Transaction};
use std::collections::BTreeMap;
use sunrise_crypto::{unwrap_stream_key, StreamKey};

use super::{Keychain, GENESIS_EPOCH, WRITABLE_KEY};
use crate::bytes::to16;
use crate::control_op::KeyHolder;
use crate::engine::META_STREAM;

/// The most holders one `key_envelope` names, and the most a recipient records
/// from one. An account has a handful of devices; this bounds what a member can
/// make every other device store.
const MAX_KEY_HOLDERS: usize = 64;

/// `stream_id -> epoch -> key`, as a `PairingGrant` carries them.
pub(crate) type PairingStreamKeys = BTreeMap<[u8; 16], BTreeMap<u32, [u8; 32]>>;

impl Keychain {
    /// The devices recorded as holding the key, for the envelope that sends it
    /// to `recipient`: everyone who delivered it here or was named by someone
    /// who did. This device and the recipient are left out, since the envelope
    /// names both already.
    ///
    /// Devices whose reads this replica bounds come first, so the cap can only
    /// drop one that is still trusted here.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn key_holders_tx(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
        key_id: [u8; 8],
        recipient: Option<&[u8; 16]>,
    ) -> rusqlite::Result<Vec<KeyHolder>> {
        let mut stmt = tx.prepare(
            "SELECT s.sender_device_id FROM stream_key_senders s
             WHERE s.stream_id = ? AND s.epoch = ? AND s.key_id = ?
             ORDER BY NOT EXISTS (SELECT 1 FROM device_read_bounds b
                                  WHERE b.device_id = s.sender_device_id),
                      s.sender_device_id",
        )?;
        let ids = stmt
            .query_map(params![&stream_id[..], epoch, &key_id[..]], |r| {
                r.get::<_, Vec<u8>>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ids
            .iter()
            .filter_map(|id| to16(id))
            .filter(|id| *id != self.device_id && Some(id) != recipient)
            .take(MAX_KEY_HOLDERS)
            .map(|device_id| KeyHolder { device_id })
            .collect())
    }

    /// Record the devices an envelope says hold its key, beside the one that
    /// sent it.
    ///
    /// The claim is the sender's and is not checked. A false one can only make
    /// this device decline to write under a key and mint one instead; it cannot
    /// make a key writable.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn record_key_holders(
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
        key_id: [u8; 8],
        holders: &[KeyHolder],
    ) -> rusqlite::Result<()> {
        for holder in holders.iter().take(MAX_KEY_HOLDERS) {
            tx.execute(
                "INSERT OR IGNORE INTO stream_key_senders
                 (stream_id, epoch, key_id, sender_device_id)
                 VALUES (?, ?, ?, ?)",
                params![&stream_id[..], epoch, &key_id[..], &holder.device_id[..]],
            )?;
        }
        Ok(())
    }

    /// Whether this device holds a key it may write under at
    /// `(stream_id, epoch)`.
    pub(super) fn has_writable_key_tx(
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
    ) -> rusqlite::Result<bool> {
        tx.query_row(
            &format!(
                "SELECT EXISTS (SELECT 1 FROM stream_keys k
                 WHERE k.stream_id = ? AND k.epoch = ? AND {WRITABLE_KEY})"
            ),
            params![&stream_id[..], epoch],
            |r| r.get(0),
        )
    }

    /// The wrapped key this device prefers at `(stream_id, epoch)`.
    ///
    /// A writable key first, then the lowest `key_id`, so that two devices
    /// holding the same keys choose the same one.
    ///
    /// **The vault-meta genesis is the exception: the row stored first.** A
    /// vault is created holding that key (derived, paired or carried by its
    /// recovery code), so any other one arrived later, from a device that chose
    /// it. Who delivered it cannot decide here, because a recovery code names
    /// nobody, and neither can its id, which its author picked by trying. Rows
    /// keep the order they were stored in, and every path that copies them
    /// (the cache, the recovery blob, a restore) preserves it.
    pub(super) fn preferred_wrap_tx(
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
    ) -> rusqlite::Result<Option<Vec<u8>>> {
        let order = if *stream_id == META_STREAM && epoch == GENESIS_EPOCH {
            "k.rowid".to_owned()
        } else {
            format!("CASE WHEN {WRITABLE_KEY} THEN 0 ELSE 1 END, k.key_id")
        };
        let mut stmt = tx.prepare(&format!(
            "SELECT k.wrapped FROM stream_keys k
             WHERE k.stream_id = ? AND k.epoch = ? ORDER BY {order} LIMIT 1"
        ))?;
        let mut rows = stmt.query(params![&stream_id[..], epoch])?;
        rows.next()?.map(|r| r.get(0)).transpose()
    }

    /// The vault-meta genesis epoch and its key: what a vault-meta envelope to
    /// a device that may hold nothing later is sealed under.
    ///
    /// Only ever [`GENESIS_EPOCH`]. A key held below it is one a device made up,
    /// and one held above it is not one every admitted device has. `None` where
    /// this device holds no genesis key it can open, and the caller falls back
    /// to the live epoch: the envelope may then wait at its recipient, but it is
    /// not sealed under a key somebody else chose.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn meta_genesis_tx(
        &self,
        tx: &Transaction<'_>,
    ) -> rusqlite::Result<Option<(u32, StreamKey)>> {
        Ok(
            Self::preferred_wrap_tx(tx, &META_STREAM, GENESIS_EPOCH)?.and_then(|wrapped| {
                unwrap_stream_key(&self.vault_root, &wrapped, &META_STREAM, GENESIS_EPOCH)
                    .ok()
                    .map(|key| (GENESIS_EPOCH, key))
            }),
        )
    }

    /// The keys a pairing grant carries: `stream_id -> epoch -> key`.
    ///
    /// The joiner stores them with no sender, so no key a read-bounded device
    /// delivered may be one it could write under. Each epoch gives the key this
    /// device prefers there, up to the live epoch, which holds a writable one,
    /// and no further. A key below it is there to read with, and is carried
    /// whoever delivered it: a Stream a lost device created would otherwise
    /// open on the joiner only once this device next synced.
    ///
    /// The vault-meta stream is stricter, because its live epoch falls back to
    /// a lower one where the highest stops being writable: above the genesis it
    /// carries writable keys only. A key left out reaches the joiner in the
    /// envelope this device seals it once it applies the joiner's certificate,
    /// with its holders named.
    ///
    /// The caller makes sure every Stream *has* a live epoch first
    /// (`Engine::pairing_stream_keys`).
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn pairing_stream_keys_tx(
        &self,
        tx: &Transaction<'_>,
    ) -> rusqlite::Result<PairingStreamKeys> {
        let mut keys = PairingStreamKeys::new();
        for (stream_id, epoch) in Self::held_epochs_tx(tx)? {
            let live = self.current_epoch_tx(tx, &stream_id)?;
            if live.is_some_and(|live| epoch > live) {
                continue;
            }
            if stream_id == META_STREAM
                && epoch > GENESIS_EPOCH
                && !Self::has_writable_key_tx(tx, &stream_id, epoch)?
            {
                continue;
            }
            let key = Self::preferred_wrap_tx(tx, &stream_id, epoch)?
                .and_then(|w| unwrap_stream_key(&self.vault_root, &w, &stream_id, epoch).ok());
            if let Some(key) = key {
                keys.entry(stream_id)
                    .or_default()
                    .insert(epoch, *key.as_bytes());
            }
        }
        Ok(keys)
    }
}
