//! Who else holds a Stream key, and which key at an epoch this device stands
//! behind: what every path that sends a key on has to ask first.
//!
//! A key this device passes on arrives under this device's name. Without more,
//! a key a revoked device planted here would reach the next device as an honest
//! one, and that device would write under it (issue #1550, ADR-0041
//! §Decision 4). So a key travels one of two ways:
//!
//! * **Only where it cannot be written under.** A build before `DOC_SCHEMA_V`
//!   37 knows no provenance, and a sender cannot tell which build will read what
//!   it seals. So no device is sent a read-bounded device's key at the epoch it
//!   would write under ([`Keychain::keys_to_pass_on_tx`],
//!   [`Keychain::pairing_stream_keys_tx`]), and the key bundle leaves out every
//!   one of them ([`Keychain::writable_stream_keys_tx`]).
//! * **With its provenance.** A `key_envelope` names the devices known to hold
//!   the key ([`Keychain::key_holders_tx`]), and the recipient records them
//!   ([`Keychain::record_key_holders`]) as if each had delivered it. That covers
//!   what the first cannot: a sender that has not heard of the revocation.

use rusqlite::{params, Transaction};
use std::collections::BTreeMap;
use sunrise_crypto::{stream_key_id, unwrap_stream_key, StreamKey, STREAM_KEY_ID_LEN};

use super::{Keychain, GENESIS_EPOCH, WRITABLE_KEY};
use crate::bytes::{hex_short, to16};
use crate::control_op::KeyHolder;
use crate::engine::META_STREAM;

/// The most holders one `key_envelope` names, and the most a recipient records
/// from one. An account has a handful of devices; this bounds what a member can
/// make every other device store.
const MAX_KEY_HOLDERS: usize = 64;

/// `stream_id -> epoch -> key`, as a `PairingGrant` carries them.
pub(crate) type PairingStreamKeys = BTreeMap<[u8; 16], BTreeMap<u32, [u8; 32]>>;

/// One Stream key a backfill sends.
pub(crate) struct KeyToSend {
    pub(crate) stream_id: [u8; 16],
    pub(crate) epoch: u32,
    pub(crate) key: StreamKey,
}

/// What [`Keychain::keys_to_pass_on_tx`] decides.
#[derive(Default)]
pub(crate) struct KeysToPassOn {
    /// By stream, then epoch, ascending.
    pub(crate) send: Vec<KeyToSend>,
    /// `stream_id -> (epoch, key)` of the keys that may be sent once the Stream
    /// has a newer epoch, and not before.
    pub(crate) held_back: BTreeMap<[u8; 16], Vec<(u32, StreamKey)>>,
}

/// Whether `err` says a row does not decode, rather than that SQLite failed.
pub(crate) const fn is_damaged_row(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::FromSqlConversionFailure(..) | rusqlite::Error::InvalidColumnType(..)
    )
}

impl Keychain {
    /// The keys to seal to a device that may be missing any of them, and the
    /// ones to keep back for now.
    ///
    /// Every key this device would write under is sent, all of those at one
    /// epoch: two devices can mint an epoch at once. A key a read-bounded device
    /// holds is only ever read with, and a recipient whose build reads no
    /// `held_by` would credit it to this device. So it is sent only where no
    /// build writes under it:
    ///
    /// * **Below the highest epoch with a writable key**, which is sent too and
    ///   is the one the recipient writes under.
    /// * **On the vault-meta stream, never beside a writable key.** That
    ///   stream's live epoch falls back to a lower one where the highest stops
    ///   being writable, so there a lower epoch is not out of reach. The key
    ///   with the epoch to itself is sent below the live one all the same: it is
    ///   the only one that opens anything there.
    ///
    /// A key left out because nothing newer supersedes it is in
    /// [`KeysToPassOn::held_back`]; minting an epoch frees it
    /// (`Engine::keys_to_pass_on`).
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn keys_to_pass_on_tx(
        &self,
        tx: &Transaction<'_>,
    ) -> rusqlite::Result<KeysToPassOn> {
        struct Held {
            epoch: u32,
            writable: Vec<StreamKey>,
            bounded: Vec<StreamKey>,
        }
        let mut out = KeysToPassOn::default();
        for at in Self::held_epochs_tx(tx)?.chunk_by(|a, b| a.0 == b.0) {
            let stream_id = at[0].0;
            let mut epochs = Vec::with_capacity(at.len());
            for &(_, epoch) in at {
                let writable = Self::writable_key_ids_tx(tx, &stream_id, epoch)?;
                let (writable, bounded) = self
                    .stream_keys_at(&stream_id, epoch)
                    .into_iter()
                    .partition(|k| writable.contains(&stream_key_id(k)));
                epochs.push(Held {
                    epoch,
                    writable,
                    bounded,
                });
            }
            let live = epochs
                .iter()
                .rev()
                .find(|e| !e.writable.is_empty())
                .map(|e| e.epoch);
            for Held {
                epoch,
                writable,
                bounded,
            } in epochs
            {
                let shared = !writable.is_empty();
                let mut send = writable;
                if bounded.is_empty() || (stream_id == META_STREAM && shared) {
                    // Nothing here to decide about.
                } else if live.is_some_and(|live| epoch < live) {
                    send.extend(bounded);
                } else {
                    let keys = bounded.into_iter().map(|key| (epoch, key));
                    out.held_back.entry(stream_id).or_default().extend(keys);
                }
                out.send.extend(send.into_iter().map(|key| KeyToSend {
                    stream_id,
                    epoch,
                    key,
                }));
            }
        }
        Ok(out)
    }

    /// The ids of the keys at `(stream_id, epoch)` this device may write under.
    fn writable_key_ids_tx(
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
    ) -> rusqlite::Result<Vec<[u8; STREAM_KEY_ID_LEN]>> {
        let mut stmt = tx.prepare(&format!(
            "SELECT k.key_id FROM stream_keys k
             WHERE k.stream_id = ? AND k.epoch = ? AND {WRITABLE_KEY}"
        ))?;
        let rows = stmt.query_map(params![&stream_id[..], epoch], |r| r.get::<_, Vec<u8>>(0))?;
        let ids = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ids
            .into_iter()
            .filter_map(|id| id.try_into().ok())
            .collect())
    }

    /// The devices recorded as holding the key, for the envelope that sends it
    /// to `recipient`: everyone who delivered it here or was named by someone
    /// who did. This device and the recipient are left out, since the envelope
    /// names both already.
    ///
    /// Devices whose reads this replica bounds come first, then the others with a
    /// certificate here. So the cap can only drop one that is still trusted, and
    /// never drops a real one for an id nobody has, which an older vault may
    /// still have recorded.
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
                      NOT EXISTS (SELECT 1 FROM devices d
                                  WHERE d.device_id = s.sender_device_id),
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
    /// this device decline to write under a key. On an ordinary Stream it mints
    /// an epoch instead. The vault-meta stream never mints on a write, so there
    /// it falls back to an older vault-meta epoch, which a device revoked
    /// earlier may hold, until the next rotation. A false claim cannot make a
    /// key writable.
    ///
    /// Only a device with a certificate here is recorded. An id nobody has can
    /// never be revoked, so it would say nothing, and recording it would let a
    /// member grow this table at will and crowd the real holders out of the
    /// lists this device sends. One key therefore has at most one row for each
    /// device of the account, and an envelope costs at most [`MAX_KEY_HOLDERS`]
    /// lookups however long its list is. No honest sender writes a longer one.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn record_key_holders(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
        key_id: [u8; 8],
        holders: &[KeyHolder],
    ) -> rusqlite::Result<()> {
        #[cfg(test)]
        if self
            .ignores_held_by
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return Ok(());
        }
        let named = holders.iter().take(MAX_KEY_HOLDERS);
        for holder in named.filter(|h| h.device_id != self.device_id) {
            tx.execute(
                "INSERT OR IGNORE INTO stream_key_senders
                 (stream_id, epoch, key_id, sender_device_id)
                 SELECT ?, ?, ?, device_id FROM devices WHERE device_id = ?",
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
        Ok(self
            .preferred_key_tx(tx, &META_STREAM, GENESIS_EPOCH)?
            .map(|key| (GENESIS_EPOCH, key)))
    }

    /// [`Self::preferred_wrap_tx`], opened. `None` where there is no such key,
    /// or its wrap does not open.
    fn preferred_key_tx(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
    ) -> rusqlite::Result<Option<StreamKey>> {
        Ok(Self::preferred_wrap_tx(tx, stream_id, epoch)?
            .and_then(|w| unwrap_stream_key(&self.vault_root, &w, stream_id, epoch).ok()))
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
    /// envelopes this device seals it once it applies the joiner's certificate,
    /// on the terms of [`Self::keys_to_pass_on_tx`].
    ///
    /// The caller makes sure every Stream *has* a live epoch first
    /// (`Engine::pairing_stream_keys`). A Stream that still has none, or whose
    /// live key does not open, is left out whole and logged: the epochs below
    /// were superseded, and the joiner would write under the highest it was
    /// handed. One damaged row stops no pairing. The vault-meta stream alone is
    /// carried without its live key, since a joiner without the genesis key
    /// could open nothing it is sent.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn pairing_stream_keys_tx(
        &self,
        tx: &Transaction<'_>,
    ) -> rusqlite::Result<PairingStreamKeys> {
        let mut keys = PairingStreamKeys::new();
        for held in Self::held_epochs_tx(tx)?.chunk_by(|a, b| a.0 == b.0) {
            let stream_id = held[0].0;
            let live = match self.current_epoch_tx(tx, &stream_id) {
                Err(e) if !is_damaged_row(&e) => return Err(e),
                live => live.ok().flatten(),
            };
            let opens = match live {
                Some(live) => self.preferred_key_tx(tx, &stream_id, live)?.is_some(),
                None => false,
            };
            if !opens {
                tracing::warn!(
                    ev = "core.key.pairing_stream_damaged",
                    stream_h = hex_short(&stream_id),
                    "a stream has no live key this device can read, so a pairing grant \
                     does not carry it"
                );
                if stream_id != META_STREAM {
                    continue;
                }
            }
            for &(_, epoch) in held {
                if live.is_some_and(|live| epoch > live) {
                    continue;
                }
                if stream_id == META_STREAM
                    && epoch > GENESIS_EPOCH
                    && !Self::has_writable_key_tx(tx, &stream_id, epoch)?
                {
                    continue;
                }
                if let Some(key) = self.preferred_key_tx(tx, &stream_id, epoch)? {
                    keys.entry(stream_id)
                        .or_default()
                        .insert(epoch, *key.as_bytes());
                }
            }
        }
        Ok(keys)
    }
}
