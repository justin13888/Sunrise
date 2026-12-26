//! What this account wrote under a planted key (ADR-0041 §Decision 4).
//!
//! A key only a cut-off device sent is *planted*: read with and never written
//! under. A device that has not heard of the revocation does write under it, and
//! no other member need hold it. What was written then would stay closed to them,
//! and on the vault-meta stream that can be a revocation. So once a device
//! learns that a key it wrote under was planted, it seals the key to every
//! member, after an epoch above it that keeps any of them from writing under it.

use std::collections::BTreeSet;

use rusqlite::{params, Transaction};
use sunrise_crypto::{decode_envelope, open_envelope_unverified, StreamKey};

use super::revocation::read_bounds_for_pairing;
use super::{Engine, META_STREAM};

impl Engine {
    /// The devices whose reads this replica bounds: read before an op is
    /// applied, for [`Self::share_what_was_written_under`]. None while this
    /// device is itself revoked, because it shares nothing then, and has all of
    /// it to share once it is taken back.
    pub(super) fn bounded_devices(
        &self,
        tx: &Transaction<'_>,
    ) -> rusqlite::Result<BTreeSet<[u8; 16]>> {
        if self.is_revoked(tx, &self.keychain.device_id())? {
            return Ok(BTreeSet::new());
        }
        read_bounds_for_pairing(tx)
    }

    /// Seal to every member each key this device wrote under that a device sent
    /// it which was not in `bounded` and is bounded now, and each vault-meta one
    /// anybody did. Each Stream that has such a key gets an epoch above first,
    /// unless it has one.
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
        if let Err(e) = self.try_share_what_was_written_under(tx, bounded, now_ms) {
            tracing::warn!(
                ev = "core.key.planted_share_failed",
                cause = %e,
                "could not seal the keys a device now cut off had sent here to the \
                 other members, so what was written under them stays closed to those"
            );
        }
    }

    fn try_share_what_was_written_under(
        &self,
        tx: &Transaction<'_>,
        bounded: &BTreeSet<[u8; 16]>,
        now_ms: u64,
    ) -> rusqlite::Result<()> {
        #[cfg(test)]
        if self.keychain.is_older_build() {
            return Ok(());
        }
        let mut cut = read_bounds_for_pairing(tx)?;
        cut.retain(|device| !bounded.contains(device));
        let me = self.keychain.device_id();
        // A revoked device holds no pen ([`Self::rotate_stream_key`]).
        if cut.is_empty() || self.is_revoked(tx, &me)? {
            return Ok(());
        }
        for (stream_id, keys) in self.keychain.planted_by_tx(tx, &cut)? {
            // On the vault-meta stream an op of anybody's counts. The cut-off
            // device may have sent this one further keys under that one, and an
            // epoch this device minted above those counts for the others only
            // once they can read of the steps between.
            let by = if stream_id == META_STREAM {
                Author::Anybody
            } else {
                Author::Device(me)
            };
            let used = written_under(tx, &stream_id, &keys, by)?;
            let Some(top) = used.iter().map(|(epoch, _)| *epoch).max() else {
                continue;
            };
            self.mint_above(tx, &stream_id, top, now_ms)?;
            for (epoch, key) in &used {
                let seal_under = self.control_key(tx, now_ms)?;
                self.emit_key_envelopes(tx, &stream_id, *epoch, key, now_ms, Some(&seal_under))?;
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
        Author::NotCutOff => "device_id NOT IN (SELECT device_id FROM device_read_bounds)",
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
