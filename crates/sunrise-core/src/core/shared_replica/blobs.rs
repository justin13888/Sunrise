//! The bytes of a shared Stream's attachments (ADR-0074, ADR-0076 §3).
//!
//! An attachment op of the owner's lands in the share's replica like any
//! other, and names a blob on the owner's relay account. The sync driver
//! fetches its bytes a chunk at a time, under the
//! share's relay grant, on the policy the account's own attachments are
//! fetched on: thumbnails, then originals under the auto-fetch threshold
//! ([`crate::blob_sync::blobs_wanted`]).
//!
//! What arrives is checked as the account's own is
//! ([`crate::blob_transfer::download`]), and written in a blob store of the
//! share's own,
//! `shared/<granter_identity_id>-<stream_id>/blobs/` beside the replica,
//! never the account's: an owner that names one of the account's own blob
//! ids writes nothing over it. What the store holds is indexed in the
//! `blob_cache` of the share's replica, never the account's. The cache's limit
//! evicts none of it. A file goes 30 days after its owner removed it
//! ([`super::erasure`]), and the rest with the share
//! (`Core::drop_held_share`).

use super::{held_shares, load_reader, newest_relay_grant, ShareKey};
use crate::blob_cache::{upsert_cached, BlobRef};
use crate::blob_sync::{blob_to_fetch, blobs_wanted};
use crate::bytes::hex_bytes;
use crate::core::{Core, CoreError};
use crate::engine::read_attachment;
use sunrise_crypto::blob_chunk::{open_chunk, ContentHasher};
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

    pub(crate) fn shared_blob_store(&self, key: ShareKey) -> Result<BlobStore, CoreError> {
        BlobStore::new(&self.shared_blob_dir(key)).map_err(CoreError::from)
    }

    /// The blobs of the attachments every readable share's replica holds and
    /// its blob store does not, which this device fetches unasked, at most
    /// `limit` of them, leaving out those waiting to be asked for again.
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
            let store = self.shared_blob_store(key)?;
            let mut replicas = self.shared_replicas.lock();
            let replica = self.share_replica(&db, &mut replicas, key)?;
            for wanted in blobs_wanted(replica.conn(), policy)? {
                if out.len() >= limit {
                    break;
                }
                let Some(blob) = blob_to_fetch(replica.conn(), &store, &wanted, now_ms)? else {
                    continue;
                };
                if self.transfers().retry_due(&blob.blob_id, now_ms) {
                    out.push(SharedBlob {
                        share: key,
                        grant,
                        blob,
                    });
                }
            }
        }
        Ok(out)
    }

    /// Index `shared` in its share's replica: all of it is in the share's
    /// blob store.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn note_shared_blob_cached(&self, shared: &SharedBlob) -> Result<(), CoreError> {
        let now_ms = i64::try_from(self.now_ms()).unwrap_or(i64::MAX);
        let db = self.db.lock();
        let mut replicas = self.shared_replicas.lock();
        let replica = self.share_replica(&db, &mut replicas, shared.share)?;
        upsert_cached(replica.conn(), &shared.blob, now_ms, true)?;
        Ok(())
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
        let mut content = ContentHasher::new();
        let mut out = Vec::new();
        for idx in 0..blob.chunk_count {
            let sealed = store
                .get_chunk(&blob.blob_id, idx)
                .map_err(CoreError::from)?;
            let Some(plain) = sealed.and_then(|sealed| {
                open_chunk(
                    &blob.blob_key,
                    &blob.blob_id,
                    idx,
                    blob.chunk_count,
                    &sealed,
                )
                .ok()
            }) else {
                return Ok(None);
            };
            content.update(&plain);
            out.extend_from_slice(&plain);
        }
        Ok(content.verify(&blob.content_hash).is_ok().then_some(out))
    }
}
