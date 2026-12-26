//! What a running core remembers of its sync session, of the attachment
//! transfers and of the passes over removed files. None of it is stored.

use super::Core;

impl Core {
    /// Where the sync session is now.
    pub(crate) fn sync_state(&self) -> sunrise_sync::SyncState {
        self.sync_shared.current_state()
    }

    /// Say the session is in `state`, for a test that has none.
    #[cfg(test)]
    pub(crate) fn pretend_sync_state(&self, state: sunrise_sync::SyncState) {
        self.sync_shared.set_state(state);
    }

    /// The live state of attachment transfers ([`crate::blob_transfer`]).
    pub(crate) fn transfers(&self) -> &crate::blob_transfer::TransferSignals {
        &self.transfers
    }

    /// What the passes over removed files remember ([`crate::blob_removal`]).
    pub(crate) const fn removals(&self) -> &crate::blob_removal::Live {
        &self.removals
    }
}
