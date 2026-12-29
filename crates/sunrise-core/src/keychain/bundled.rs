//! Which Stream keys the account's key bundle carries, and which it leaves out
//! (ADR-0069, ADR-0041 §Decision 4).
//!
//! The reader credits every key to the publisher and writes under the highest it is
//! handed. So a bundle carries what the account may write under, and below that the
//! keys to read with.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;

use rusqlite::Transaction;
use sunrise_crypto::{stream_key_id, BundledKey, STREAM_KEY_ID_LEN};

use super::other_identity::KnownIdentities;
use super::predicates::{COUNTED_KEY, UNHELD_KEY};
use super::{Keychain, KeychainError};
use crate::bytes::to16;
use crate::engine::META_STREAM;

/// The most keys of cut-off devices a bundle carries at one epoch of a Stream, those
/// this device had first. Such a device can make up as many as it likes.
const MAX_PLANTED_AT_AN_EPOCH: usize = 4;

/// The most it carries in all, well below what a bundle may hold
/// ([`sunrise_crypto::MAX_BUNDLE_KEYS`]).
const MAX_PLANTED: usize = 1 << 12;

/// `(stream_id, epoch)`.
type At = ([u8; 16], u32);

/// What this device holds, as its key bundle sees it.
#[derive(Debug, Clone, Default)]
pub(crate) struct AccountKeys {
    /// What the bundle carries.
    pub(crate) carried: Vec<BundledKey>,
    /// What it leaves out, being said to go with an account identity this device does
    /// not know ([`Keychain::of_another_identity_tx`]).
    pub(crate) of_another: Vec<BundledKey>,
    /// Where it leaves a key out for now that belongs in it: a later bundle has it.
    pub(crate) owed: BTreeSet<At>,
    /// How many keys this device holds at each epoch, whoever they are from.
    pub(crate) held: BTreeMap<At, u32>,
    /// How many of `carried` are known only from cut-off devices.
    pub(crate) planted: usize,
}

/// One row of `stream_keys`.
struct Held {
    at: At,
    key: BundledKey,
    counted: bool,
    unheld: bool,
    of_another: bool,
}

impl Keychain {
    /// Every Stream key this device holds, by what the account's key bundle does with
    /// it.
    ///
    /// * **The account's own** ([`COUNTED_KEY`]) up to the counted epoch
    ///   ([`Self::counted_epoch_tx`]), and at that one only what the account may write
    ///   under, since the reader writes under the highest it is handed. A key at it
    ///   that a cut-off device was given is owed: the next bundle has it, once an epoch
    ///   is minted above.
    /// * **One known only from cut-off devices, to read with**, below the highest that
    ///   is the account's own. The reader takes it for the publisher's and could write
    ///   under it otherwise (issue #280). A bundle is one piece, so whoever has that
    ///   key has the one above it. On the vault-meta stream not one beside a key of the
    ///   account's, as [`Self::keys_to_pass_on_tx`] has it. What a removed device wrote
    ///   before its removal is read with these, and without them a pinned bundle from
    ///   before the removal would have a key no later one has (issue #1639).
    /// * **None said to go with an account identity not in `known`**
    ///   ([`Self::of_another_identity_tx`]): the bundle is sealed to the one this
    ///   device knows. That is logged.
    ///
    /// One sealed to an identity since replaced is carried, though nobody who knows
    /// writes under it: what was written there before is read with it.
    ///
    /// # Errors
    /// SQLite failure, or [`KeychainError::UnreadableRow`] for an epoch that
    /// does not fit.
    pub(crate) fn account_stream_keys_tx(
        &self,
        tx: &Transaction<'_>,
        known: &KnownIdentities,
    ) -> Result<AccountKeys, KeychainError> {
        let mut out = AccountKeys::default();
        let rows = self.held_for_the_bundle_tx(tx, known)?;
        for of_stream in rows.chunk_by(|a, b| a.at.0 == b.at.0) {
            self.bundle_stream_tx(tx, of_stream, &mut out)?;
        }
        // Asked at every tick, so said when it changes.
        let left_out = out.of_another.len();
        if self.left_out.swap(left_out, Ordering::Relaxed) != left_out && left_out > 0 {
            tracing::warn!(
                ev = "core.key.left_out_of_bundle",
                n_total = left_out,
                "keys go with an account identity this device does not know, so its key \
                 bundle is without them until it does"
            );
        }
        Ok(out)
    }

    /// Every key that opens, by Stream, in the order they were stored.
    fn held_for_the_bundle_tx(
        &self,
        tx: &Transaction<'_>,
        known: &KnownIdentities,
    ) -> Result<Vec<Held>, KeychainError> {
        type Row = (Vec<u8>, i64, Vec<u8>, bool, bool);
        let of_another = Self::of_another_identity_tx(tx, known, None)?;
        let sql = format!(
            "SELECT k.stream_id, k.epoch, k.key_id, {COUNTED_KEY}, {UNHELD_KEY}
             FROM stream_keys k WHERE k.epoch >= 1 ORDER BY k.stream_id, k.rowid"
        );
        #[cfg(test)]
        let sql = self.older_bundle_sql().unwrap_or(sql);
        let mut stmt = tx.prepare(&sql)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<rusqlite::Result<Vec<Row>>>()?;
        let cache = self.cache.lock();
        let mut out = Vec::with_capacity(rows.len());
        for (stream, epoch, key_id, counted, unheld) in rows {
            // A malformed stream id is skipped as `load_cache` skips it: it
            // names no stream, so no reader could use the key.
            let (Some(stream_id), Ok(id)) =
                (to16(&stream), <[u8; STREAM_KEY_ID_LEN]>::try_from(key_id))
            else {
                continue;
            };
            let epoch = u32::try_from(epoch).map_err(|_| KeychainError::UnreadableRow("epoch"))?;
            let at = (stream_id, epoch);
            let opened = cache.get(&at).into_iter().flatten();
            let Some(key) = opened.into_iter().find(|k| stream_key_id(k) == id) else {
                continue;
            };
            out.push(Held {
                at,
                key: BundledKey {
                    stream_id,
                    epoch,
                    key: key.clone(),
                },
                counted,
                unheld,
                of_another: of_another.contains_key(&(stream_id, epoch, id)),
            });
        }
        Ok(out)
    }

    /// [`Self::account_stream_keys_tx`] for the keys of one Stream.
    fn bundle_stream_tx(
        &self,
        tx: &Transaction<'_>,
        rows: &[Held],
        out: &mut AccountKeys,
    ) -> Result<(), KeychainError> {
        let Some(stream_id) = rows.first().map(|k| k.at.0) else {
            return Ok(());
        };
        let top = self.counted_epoch_tx(tx, &stream_id)?;
        let mut highest = None;
        for k in rows {
            *out.held.entry(k.at).or_default() += 1;
            let epoch = k.at.1;
            if k.of_another {
                out.of_another.push(k.key.clone());
            } else if !k.counted {
                // Below, once the highest of the account's own is known.
            } else if Some(epoch) > top || (Some(epoch) == top && !k.unheld) {
                out.owed.insert(k.at);
            } else {
                out.carried.push(k.key.clone());
                highest = highest.max(Some(epoch));
            }
        }
        let ours: BTreeSet<At> = rows.iter().filter(|k| k.counted).map(|k| k.at).collect();
        let mut settled = None;
        let mut planted: BTreeMap<At, usize> = BTreeMap::new();
        for k in rows.iter().filter(|k| !k.counted && !k.of_another) {
            let beside = stream_id == META_STREAM && ours.contains(&k.at);
            if Some(k.at.1) < highest && !beside {
                let here = planted.entry(k.at).or_default();
                *here += 1;
                if *here <= MAX_PLANTED_AT_AN_EPOCH && out.planted < MAX_PLANTED {
                    out.planted += 1;
                    out.carried.push(k.key.clone());
                }
                continue;
            }
            let settled = match settled {
                Some(settled) => settled,
                None => *settled.insert(self.current_epoch_tx(tx, &stream_id)?.is_some()),
            };
            if !settled {
                // The epoch that will be minted goes above it.
                out.owed.insert(k.at);
            }
        }
        Ok(())
    }
}
