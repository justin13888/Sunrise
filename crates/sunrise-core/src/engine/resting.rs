//! Streams nobody writes to (ADR-0041 §Decision 4).
//!
//! A Stream this device could not write to gets an epoch from the next write.
//! Until then its live key is in no key bundle and its state in no snapshot this
//! device writes, because both are only for keys it would write under. The relay
//! drops an op after thirty days, and an account restored from the recovery code
//! after that has nothing else to read the Stream from. Two devices that each
//! lack a different Stream's key also wait for each other to publish a bundle
//! that has both, so no later key reaches it either.
//!
//! So such a Stream gets the epoch without a write, once it has gone a week
//! without one.

use std::collections::BTreeSet;

use sunrise_storage::Db;

use super::compaction::last_heard;
use super::{Engine, EngineError};

/// How long a Stream is left to the next write, and to the device that made its
/// live key. Well inside the thirty days a relay keeps an op for.
///
/// A key that has just arrived may be followed by the envelope that says who
/// made it, as every grant's is. A minted key is new too, so no Stream gets more
/// than one epoch from a device in this time, whatever made it need one.
const RESTS_FOR_MS: u64 = 7 * 86_400_000;

impl Engine {
    /// Mint an epoch for each Stream this device could not write to, whose live
    /// key has been here for [`RESTS_FOR_MS`]. Returns how many it minted.
    ///
    /// For a session that has read everything there is, before it publishes.
    /// Only a device that may publish the key bundle does this.
    ///
    /// A key another member of a build that names makers made is left to that
    /// member while it is heard from. It mints here itself once it hears of the
    /// revocation. If it never does, because the two devices' read bounds do not
    /// agree, each finds the other's next epoch sealed to a device it has cut
    /// off, and minting above it would go on for as long as both sync. So only
    /// the device with the higher id waits. The other one mints, once, and its
    /// bundle and its snapshots then carry every Stream. If both waited, each
    /// for a key the other made, no bundle would. A key
    /// nobody named the maker of has nobody to wait for: it comes from before
    /// migration 0068 or from `core-v0.2.0`, which mints only for a write.
    ///
    /// The account identity can be replaced with nobody cut off. A Stream made by a
    /// device that had not heard of that needs an epoch as well: its key is for the
    /// identity that was shut out.
    ///
    /// A Stream known only from a device that is cut off is left alone, since
    /// that device could have one minted by sending a key.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn mint_for_resting_streams(&self, db: &mut Db) -> Result<usize, EngineError> {
        #[cfg(test)]
        if self.keychain.is_older_build() {
            return Ok(0);
        }
        let now_ms = self.clock.now_ms();
        let since_ms = now_ms.saturating_sub(RESTS_FOR_MS);
        let me = self.keychain.device_id();
        let minted = db.with_tx(|tx| {
            // Nothing else leaves a Stream without a key to write under.
            let any_shut_out = "SELECT EXISTS (SELECT 1 FROM device_read_bounds)
                 OR EXISTS (SELECT 1 FROM shut_out_identities)";
            if !tx.query_row(any_shut_out, [], |r| r.get(0))? || !self.may_publish_keys(tx)? {
                return Ok(0);
            }
            let mut leave = BTreeSet::new();
            for stream_id in Self::streams_with_keys(tx)? {
                let mut rests = false;
                if let Some(makers) = self.keychain.resting_tx(tx, &stream_id, since_ms)? {
                    rests = true;
                    for maker in makers.iter().filter(|maker| **maker < me) {
                        rests &= last_heard(tx, maker)?.is_none_or(|heard| heard < since_ms);
                    }
                }
                if !rests {
                    leave.insert(stream_id);
                }
            }
            Ok(self.mint_missing_epochs(tx, &leave, now_ms)?.len())
        })?;
        if minted > 0 {
            tracing::info!(
                ev = "core.key.resting_streams_minted",
                n_total = minted as u64,
                "streams nobody had written to got an epoch, so that the account's key \
                 bundle and the snapshots carry them"
            );
        }
        Ok(minted)
    }
}
