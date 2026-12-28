//! What a running core remembers of its sync session, of the attachment
//! cache, fetches and transfers, and of the passes over removed files. None of
//! it is stored.

use super::Core;
use crate::sync_driver::SyncShared;

impl Core {
    /// The driver's live state: what a `Subscribe` built from this core
    /// records it named, read where a frame for one of those Streams lands.
    pub(crate) fn sync_live(&self) -> &SyncShared {
        &self.sync_shared
    }

    /// The cancellation flags and outcome broadcast behind
    /// [`Core::fetch_attachment`].
    pub(crate) fn blob_fetch_signals(&self) -> &crate::blob_fetch::BlobFetchSignals {
        &self.blob_fetch
    }

    /// The reported network and the open previews behind the attachment
    /// cache ([`crate::blob_cache`]).
    pub(crate) fn cache_signals(&self) -> &crate::blob_cache::CacheSignals {
        &self.cache
    }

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

    /// What this device knows of the files the relay lacks
    /// ([`crate::blob_reupload`]).
    pub(crate) const fn relay_files(&self) -> &crate::blob_reupload::RelayFiles {
        &self.relay_files
    }

    /// What the passes over removed files remember ([`crate::blob_removal`]).
    pub(crate) const fn removals(&self) -> &crate::blob_removal::Live {
        &self.removals
    }
}
