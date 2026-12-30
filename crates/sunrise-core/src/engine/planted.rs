//! What this account wrote under a planted key (ADR-0041 §Decision 4).
//!
//! A cut-off device chooses the keys it sends, and whom it sends them to. A
//! device that has not heard of the revocation writes under one like any other,
//! and no other member need hold it. What was written then would stay closed to
//! them, and on the vault-meta stream that can be a certificate. So once a device
//! hears, it seals each key it wrote under that the cut-off device had a hand in
//! to the members nobody else is known to have sent it to, after an epoch above
//! it that keeps any of them from writing under it.

use std::collections::BTreeSet;

use rusqlite::{params, Transaction};
use sunrise_crypto::{decode_envelope, open_envelope_unverified, stream_key_id, StreamKey};

use super::oplog::EnvelopeRecipients;
use super::{Engine, META_STREAM};
use crate::bytes::to16;
use crate::keychain::{Keychain, KeysByStream};

impl Engine {
    /// The devices this replica has cut off: read before an op is
    /// applied, for [`Self::share_what_was_written_under`]. None while this
    /// device is itself revoked, because it shares nothing then, and has all of
    /// it to share once it is taken back.
    pub(super) fn devices_cut_off(
        &self,
        tx: &Transaction<'_>,
    ) -> rusqlite::Result<BTreeSet<[u8; 16]>> {
        if self.is_revoked(tx, &self.keychain.device_id())? {
            return Ok(BTreeSet::new());
        }
        cut_off_devices(tx)
    }

    /// Seal each key this device wrote under that a device not in `bounded` and
    /// bounded now has touched ([`Keychain::touched_by_tx`]), and each such
    /// vault-meta one anybody wrote under, to the members no device believed here
    /// says have it. Each Stream that has such a key gets an epoch above first,
    /// unless it has one.
    ///
    /// Whether the key counts as the account's by now does not matter. One
    /// certificate published again has a device that has not heard pass a planted
    /// key on, and its word then counts (issue #1558). A key a member made is one
    /// it sealed to everybody it meant to, so it goes to nobody.
    ///
    /// Run once for each device that is cut off, by whoever wrote under its keys,
    /// so it costs a Stream at most one epoch for each of the two.
    ///
    /// A failure is logged and the op that bounded the device stands.
    pub(super) fn share_what_was_written_under(
        &self,
        tx: &Transaction<'_>,
        bounded: &BTreeSet<[u8; 16]>,
        now_ms: u64,
    ) {
        let shared = cut_off_devices(tx).and_then(|mut cut| {
            // Its own cut says nothing of any key.
            let me = self.keychain.device_id();
            cut.retain(|device| !bounded.contains(device) && *device != me);
            let touched = self.touched_by(tx, &cut, true)?;
            self.share_what_members_lack(tx, touched, Author::Anybody, now_ms)
        });
        Self::log_a_failed_share(shared);
    }

    /// [`Self::share_what_was_written_under`] for every device cut off here,
    /// where this device has just applied a certificate.
    ///
    /// A device paired by one that had not heard writes its certificate under
    /// what the grant carried, which may be planted. The certificate can reach
    /// this device after the revocation did, and the others take nothing its
    /// author sends until they can open it, the key included. Somebody who can
    /// has to pass that key on.
    ///
    /// Only an op of a device that is not cut off counts, so that one that is
    /// cannot have an epoch minted. It costs none where every member has the key.
    /// The new device itself leaves this to whoever gave it the grant.
    pub(super) fn share_what_a_newcomer_wrote_under(&self, tx: &Transaction<'_>, now_ms: u64) {
        let shared = cut_off_devices(tx).and_then(|cut| {
            let mut touched = self.touched_by(tx, &cut, false)?;
            touched.retain(|stream, _| *stream == META_STREAM);
            self.share_what_members_lack(tx, touched, Author::NotCutOff, now_ms)
        });
        Self::log_a_failed_share(shared);
    }

    fn log_a_failed_share(shared: rusqlite::Result<()>) {
        if let Err(e) = shared {
            tracing::warn!(
                ev = "core.key.planted_share_failed",
                cause = %e,
                "could not seal the keys a device now cut off had sent here to the \
                 other members, so what was written under them stays closed to those"
            );
        }
    }

    /// [`Keychain::touched_by_tx`], and nothing where this device shares nothing.
    fn touched_by(
        &self,
        tx: &Transaction<'_>,
        cut: &BTreeSet<[u8; 16]>,
        granted: bool,
    ) -> rusqlite::Result<KeysByStream> {
        #[cfg(test)]
        if self.keychain.is_older_build() {
            return Ok(KeysByStream::new());
        }
        // A revoked device holds no pen ([`Self::rotate_stream_key`]).
        if cut.is_empty() || self.is_revoked(tx, &self.keychain.device_id())? {
            return Ok(KeysByStream::new());
        }
        self.keychain.touched_by_tx(tx, cut, granted)
    }

    /// Seal each of `touched` that was written under to the members that lack it,
    /// `on_meta` saying whose ops count on the vault-meta stream.
    fn share_what_members_lack(
        &self,
        tx: &Transaction<'_>,
        touched: KeysByStream,
        on_meta: Author,
        now_ms: u64,
    ) -> rusqlite::Result<()> {
        if touched.is_empty() {
            return Ok(());
        }
        let members = self.members(tx)?;
        let known = self.known_identities(tx)?;
        for (stream_id, keys) in touched {
            let mut lacked = Vec::new();
            for (epoch, key) in keys {
                let key_id = stream_key_id(&key);
                let named = (stream_id, epoch, key_id);
                // A device shut out by an identity this one does not know of can still
                // certify itself here, under any name. And a bundle does not say whom
                // its publisher keeps a key from.
                if Self::told_identity(tx, &known, named)?.is_some()
                    || Keychain::left_to_its_publisher_tx(tx, named)?.is_some()
                {
                    continue;
                }
                let mut lacks = false;
                for (id, _) in &members {
                    lacks = lacks || !Keychain::was_sent_tx(tx, &stream_id, epoch, key_id, id)?;
                }
                if lacks {
                    lacked.push((epoch, key));
                }
            }
            // On the vault-meta stream an op of others counts too. The cut-off
            // device may have sent this one further keys under that one, and an
            // epoch this device minted above those counts for the others only
            // once they can read of the steps between.
            let by = if stream_id == META_STREAM {
                on_meta
            } else {
                Author::Device(self.keychain.device_id())
            };
            let used = written_under(tx, &stream_id, &lacked, by)?;
            let Some(top) = used.iter().map(|(epoch, _)| *epoch).max() else {
                continue;
            };
            self.mint_above(tx, &stream_id, top, now_ms)?;
            let seal_under = self.control_key(tx, now_ms)?;
            for (epoch, key) in &used {
                let (seal_under, to) = (Some(&seal_under), EnvelopeRecipients::Lacking);
                self.emit_key_envelopes_to(tx, &stream_id, *epoch, key, now_ms, seal_under, to)?;
                // A share of the Stream can be one a removed device granted, to an identity
                // of its own. The epoch above goes to every share this device knows of.
                let key_id = stream_key_id(key);
                if Keychain::unheard_revoked_tx(tx, &stream_id, *epoch, key_id)?.is_empty() {
                    self.reseal_shares(tx, &stream_id, *epoch, key, now_ms, seal_under)?;
                }
            }
        }
        Ok(())
    }

    /// Mint an epoch of `stream_id` above `above`, unless this device already
    /// writes under one. Returns the epoch it minted.
    pub(super) fn mint_above(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        above: u32,
        now_ms: u64,
    ) -> rusqlite::Result<Option<u32>> {
        if self.keychain.current_epoch_tx(tx, stream_id)? > Some(above) {
            return Ok(None);
        }
        let seal_under = self.control_key(tx, now_ms)?;
        let (epoch, key) =
            self.keychain
                .mint_epoch_above(tx, stream_id, above, self.rng.as_ref(), now_ms)?;
        self.emit_key_envelopes(tx, stream_id, epoch, &key, now_ms, Some(&seal_under))?;
        Ok(Some(epoch))
    }
}

/// Whose ops [`written_under`] looks at.
#[derive(Clone, Copy)]
pub(super) enum Author {
    Device([u8; 16]),
    /// Any device that is not read-bounded. A bounded one could otherwise have
    /// an epoch minted by writing an op.
    NotCutOff,
    Anybody,
}

/// Every device this replica has cut off: a row of the view `cut_off_devices` (migration 0070).
fn cut_off_devices(tx: &Transaction<'_>) -> rusqlite::Result<BTreeSet<[u8; 16]>> {
    let mut stmt = tx.prepare("SELECT device_id FROM cut_off_devices")?;
    let ids = stmt
        .query_map([], |r| r.get::<_, Vec<u8>>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(ids.iter().filter_map(|id| to16(id)).collect())
}

/// Those of `keys` that an op of `by` this device holds in `stream_id` is sealed
/// under.
///
/// The payload's tag decides. The signature was checked when the op was stored,
/// and nothing is read out of it here.
pub(super) fn written_under(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    keys: &[(u32, StreamKey)],
    by: Author,
) -> rusqlite::Result<Vec<(u32, StreamKey)>> {
    let author = match by {
        Author::Device(_) => "device_id = ?2",
        Author::NotCutOff => "device_id NOT IN (SELECT device_id FROM cut_off_devices)",
        Author::Anybody => "1",
    };
    let mut stmt = tx.prepare(&format!(
        "SELECT envelope FROM ops WHERE stream_id = ?1 AND (?2 IS NULL OR {author})
         ORDER BY rowid DESC"
    ))?;
    let device = match &by {
        Author::Device(id) => &id[..],
        Author::NotCutOff | Author::Anybody => &[],
    };
    let mut rows = stmt.query(params![&stream_id[..], device])?;
    let mut unused: Vec<_> = keys.to_vec();
    let mut used = Vec::new();
    while !unused.is_empty() {
        let Some(row) = rows.next()? else {
            break;
        };
        let Ok(env) = decode_envelope(&row.get::<_, Vec<u8>>(0)?) else {
            continue;
        };
        let found = unused.iter().position(|(epoch, key)| {
            *epoch == env.epoch && open_envelope_unverified(&env, key).is_ok()
        });
        if let Some(at) = found {
            used.push(unused.swap_remove(at));
        }
    }
    Ok(used)
}
