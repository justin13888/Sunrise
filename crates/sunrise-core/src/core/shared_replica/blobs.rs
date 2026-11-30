//! The bytes of a shared Stream's attachments (ADR-0074, ADR-0076 §3).
//!
//! An attachment op of the owner's lands in the share's replica like any
//! other, and names a blob on the owner's relay account. The sync driver
//! fetches its bytes with `GET /api/v1/blobs/{blob_id}?grant=`, under the
//! share's relay grant, on the policy the account's own attachments are
//! fetched on: thumbnails, then originals under the auto-fetch threshold
//! ([`crate::blob_sync::fetch_candidates`]).
//!
//! What arrives is checked to be the attachment's, every chunk opened under
//! its key and the whole held to its content hash, before it is written, and
//! it is written in a blob store of the share's own,
//! `shared/<granter_identity_id>-<stream_id>/blobs/` beside the replica,
//! never the account's: an owner that names one of the account's own blob
//! ids writes nothing over it. The store is not indexed in the account's
//! `blob_cache` and is not evicted; it goes with the share
//! (`Core::drop_held_share`).

use super::{held_shares, load_reader, newest_relay_grant, ShareKey};
use crate::blob_cache::BlobRef;
use crate::blob_sync::{fetch_candidates, missing_from, open_checked, store_checked};
use crate::bytes::hex_bytes;
use crate::core::{Core, CoreError};
use crate::engine::read_attachment;
use sunrise_id::EntityRef;
use sunrise_storage::BlobStore;

/// One blob of a shared Stream's attachment, and the grant it is read
/// through.
#[derive(Debug, Clone)]
pub(crate) struct SharedBlob {
    /// The share whose replica names it.
    pub(crate) share: ShareKey,
    /// The relay grant the share is read through.
    pub(crate) grant: [u8; 16],
    /// The blob.
    pub(crate) blob: BlobRef,
}

impl Core {
    /// Where the share `key` keeps its attachments' bytes.
    pub(super) fn shared_blob_dir(&self, key: ShareKey) -> std::path::PathBuf {
        self.vault_dir()
            .join("shared")
            .join(format!("{}-{}", hex_bytes(&key.0), hex_bytes(&key.1)))
    }

    fn shared_blob_store(&self, key: ShareKey) -> Result<BlobStore, CoreError> {
        BlobStore::new(&self.shared_blob_dir(key)).map_err(CoreError::from)
    }

    /// The blobs of the attachments every readable share's replica holds and
    /// its blob store does not, which this device fetches unasked, at most
    /// `limit` of them: the shared half of
    /// [`Core::attachments_awaiting_bytes`]'s queue.
    ///
    /// A share is left out where nothing it named could be read: expired, its
    /// grant ended, its granter's key not kept, or no replica yet.
    ///
    /// # Errors
    /// Storage or blob store failures.
    pub(crate) fn shared_blobs_awaiting_bytes(
        &self,
        limit: usize,
    ) -> Result<Vec<SharedBlob>, CoreError> {
        let policy = self.current_auto_fetch_policy();
        let now_ms = self.now_ms();
        let db = self.db.lock();
        let mut out = Vec::new();
        for held in held_shares(&db)? {
            if out.len() >= limit {
                break;
            }
            let key = (held.granter_identity_id, held.stream_id);
            if held.expires_at_ms.is_some_and(|at| now_ms >= at)
                || !matches!(load_reader(&db, key)?, Some((_, None)))
                || !self.replica_path(key).exists()
            {
                continue;
            }
            let Some(grant) = newest_relay_grant(&db, key)? else {
                continue;
            };
            let candidates = {
                let mut replicas = self.shared_replicas.lock();
                let replica = self.share_replica(&db, &mut replicas, key)?;
                fetch_candidates(replica.conn(), policy)?
            };
            let store = self.shared_blob_store(key)?;
            out.extend(
                missing_from(&store, candidates, limit - out.len())?
                    .into_iter()
                    .map(|blob| SharedBlob {
                        share: key,
                        grant,
                        blob,
                    }),
            );
        }
        Ok(out)
    }

    /// Store `body`, fetched for `blob` through its share's grant, in the
    /// share's blob store, once it is checked to be the attachment's. Returns
    /// whether it was.
    ///
    /// # Errors
    /// Blob store failures.
    pub(crate) fn store_fetched_shared(
        &self,
        blob: &SharedBlob,
        body: &[u8],
    ) -> Result<bool, CoreError> {
        store_checked(&self.shared_blob_store(blob.share)?, &blob.blob, body)
    }

    /// The bytes of `attachment`, an attachment of the owner's Stream
    /// `stream_id` shared by `granter_identity_id`, as the share's replica
    /// names it: `None` where the replica holds no such attachment or its
    /// bytes have not been fetched.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; [`crate::engine::EngineError::Invalid`]
    /// where no share of the Stream is held from that granter; storage or blob
    /// store failures.
    pub fn shared_attachment_bytes(
        &self,
        granter_identity_id: [u8; 16],
        stream_id: [u8; 16],
        attachment: EntityRef,
    ) -> Result<Option<Vec<u8>>, CoreError> {
        self.ensure_open()?;
        let key = (granter_identity_id, stream_id);
        let att = {
            let db = self.db.lock();
            super::held_share(&db, key)?;
            if !self.replica_path(key).exists() {
                return Ok(None);
            }
            let mut replicas = self.shared_replicas.lock();
            let replica = self.share_replica(&db, &mut replicas, key)?;
            read_attachment(replica.conn(), attachment.bytes())?
        };
        let Some(att) = att.filter(|a| !a.deleted) else {
            return Ok(None);
        };
        let blob = BlobRef::original(&att);
        let store = self.shared_blob_store(key)?;
        let mut sealed = Vec::with_capacity(blob.chunk_count as usize);
        for idx in 0..blob.chunk_count {
            match store
                .get_chunk(&blob.blob_id, idx)
                .map_err(CoreError::from)?
            {
                Some(chunk) => sealed.push(chunk),
                None => return Ok(None),
            }
        }
        let pieces: Vec<&[u8]> = sealed.iter().map(Vec::as_slice).collect();
        Ok(open_checked(&blob, &pieces))
    }
}
