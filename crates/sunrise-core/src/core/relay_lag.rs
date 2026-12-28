//! The vault's side of finding out what a relay lost
//! ([`crate::snapshot_sync::rollback`], ADR-0086).

use std::collections::HashMap;

use super::{Core, CoreError, MetaRead};
use crate::engine::{Reach, RelayLag};
use crate::snapshot_sync::Withheld;

impl Core {
    /// [`crate::engine::Engine::relay_lag`]. The outbox depth readers see goes
    /// up by what was queued again.
    ///
    /// Where the relay lacks anything of `stream`, this process forgets that it
    /// saw a record of it pinned: the pin is as old as the log.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn relay_lag(
        &self,
        stream: [u8; 16],
        heads: &HashMap<[u8; 16], u64>,
    ) -> Result<RelayLag, CoreError> {
        let lag = self.engine.relay_lag(&mut self.db.lock(), &stream, heads)?;
        if lag != RelayLag::default() {
            self.published_snapshots.lock().remove(&stream);
            *self.published_key_bundle.lock() = None;
            *self.published_identity_chain.lock() = None;
        }
        Ok(lag)
    }

    /// The relay has replayed `stream` to the end, and reported no gap in it.
    ///
    /// Until then a `Subscribe` starts at the end of this device's own prefix,
    /// though it leapt (ADR-0086 §4): a restore that could not read what it
    /// replaced may have lost ops that are on the relay, and above a leap nothing
    /// would ask for them. It is kept for as long as the vault is open, since a
    /// restore is made in one that is closed.
    pub(crate) fn note_own_replayed(&self, stream: [u8; 16]) {
        self.own_replayed.lock().insert(stream);
    }

    /// Whether this device wrote an op of `stream` that the relay has not
    /// acknowledged. A read failure says yes: nothing is claimed for the relay
    /// then.
    pub(crate) fn has_unsent(&self, stream: &[u8; 16]) -> bool {
        self.engine
            .has_unsent(&self.db.lock(), stream)
            .unwrap_or(true)
    }

    /// Whether the last failure at `stream`'s pin is still being waited out
    /// ([`Self::note_pin_failed`]). A read failure waits too.
    pub(crate) fn waits_for_pin(&self, stream: &[u8; 16]) -> bool {
        self.pin_waits(&self.db.lock(), stream).unwrap_or(true)
    }

    /// Whether a repair that kept `stream`'s pin as it was may end otherwise now:
    /// what `withheld` says it waits for has come, or, where this vault could
    /// write no record of the stream, it can.
    pub(crate) fn kept_pin_is_due(
        &self,
        stream: &[u8; 16],
        withheld: &Withheld,
        meta: MetaRead,
    ) -> bool {
        match withheld.get(stream) {
            Some(held) => self.pin_readiness(meta).is_ok_and(|now| held.is_due(now)),
            None => self.can_seal(*stream).is_ok_and(|no| no.is_none()),
        }
    }

    /// Every stream this vault knows it lacks an op of, where none of its ops
    /// waits here for a key. A read failure names none: the next look asks again.
    pub(crate) fn streams_with_holes(&self) -> Vec<[u8; 16]> {
        crate::engine::Engine::streams_with_holes(&self.db.lock()).unwrap_or_default()
    }

    /// Whether the record pinned for `stream` as `blob_id` is one a device of
    /// this account applies, and reaches everything in `lost`. `None` where
    /// this vault has not read what it claims ([`Self::note_pin_claim`]).
    ///
    /// The devices with two chains are left out: how far a claim reaches in one
    /// says nothing of the other, and [`Self::pin_is_complete`] is what keeps a
    /// record of both.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn pin_reaches(
        &self,
        stream: [u8; 16],
        blob_id: [u8; 16],
        lost: &Reach,
    ) -> Result<Option<bool>, CoreError> {
        let mut db = self.db.lock();
        let Some(claim) = self.claim_of(&mut db, stream, blob_id)? else {
            return Ok(None);
        };
        if !self.engine.claim_stands(&db, &claim)? {
            return Ok(Some(false));
        }
        let forks = self.engine.claim_forks(&mut db, &stream, &claim)?;
        let mut lost = lost.clone();
        lost.retain(|device, _| !forks.contains(device));
        Ok(Some(claim.reaches(&lost)))
    }
}
