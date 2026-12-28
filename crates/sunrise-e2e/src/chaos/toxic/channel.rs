//! The blob channel of a [`Toxic`](super::Toxic) transport: the inner
//! transport's, refused while the link is partitioned.

use async_trait::async_trait;
use sunrise_sync::transport::{
    BlobChunk, BlobCommit, BlobRemoval, BlobRestored, RemovedBlob, Transport, TransportError,
};

use super::FaultHandle;

pub(super) struct ToxicChannel {
    pub(super) inner: Box<dyn Transport>,
    pub(super) faults: FaultHandle,
}

impl ToxicChannel {
    /// The transport under this one, unless the link is partitioned.
    fn link(&mut self) -> Result<&mut dyn Transport, TransportError> {
        if self.faults.is_partitioned() {
            return Err(TransportError::Unavailable("partitioned".into()));
        }
        Ok(self.inner.as_mut())
    }
}

#[async_trait]
impl Transport for ToxicChannel {
    async fn send_frame(&mut self, frame: Vec<u8>) -> Result<(), TransportError> {
        self.link()?.send_frame(frame).await
    }

    async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        self.link()?.recv_frame().await
    }

    async fn close(&mut self) -> Result<(), TransportError> {
        self.inner.close().await
    }

    async fn blob_init(
        &mut self,
        stream_id: &[u8; 16],
        chunk_count: u32,
        size_bytes: u64,
    ) -> Result<String, TransportError> {
        self.link()?
            .blob_init(stream_id, chunk_count, size_bytes)
            .await
    }

    async fn blob_put_chunk(
        &mut self,
        upload_id: &str,
        chunk_idx: u32,
        bytes: &[u8],
    ) -> Result<(), TransportError> {
        self.link()?
            .blob_put_chunk(upload_id, chunk_idx, bytes)
            .await
    }

    async fn blob_finalize(
        &mut self,
        upload_id: &str,
        ciphertext_hash: &[u8; 32],
        chunk_hashes: &[[u8; 32]],
    ) -> Result<BlobCommit, TransportError> {
        self.link()?
            .blob_finalize(upload_id, ciphertext_hash, chunk_hashes)
            .await
    }

    async fn blob_upload_status(
        &mut self,
        upload_id: &str,
    ) -> Result<Option<Vec<u32>>, TransportError> {
        self.link()?.blob_upload_status(upload_id).await
    }

    async fn blob_fetch_chunk(
        &mut self,
        blob_id: &[u8; 16],
        chunk_idx: u32,
        grant: Option<&[u8; 16]>,
    ) -> Result<BlobChunk, TransportError> {
        self.link()?
            .blob_fetch_chunk(blob_id, chunk_idx, grant)
            .await
    }

    async fn blob_delete(
        &mut self,
        blob_id: &[u8; 16],
        removed: &RemovedBlob,
    ) -> Result<BlobRemoval, TransportError> {
        self.link()?.blob_delete(blob_id, removed).await
    }

    async fn blob_restore(&mut self, blob_id: &[u8; 16]) -> Result<BlobRestored, TransportError> {
        self.link()?.blob_restore(blob_id).await
    }

    async fn blobs_missing(&mut self, blobs: &[[u8; 16]]) -> Result<Vec<[u8; 16]>, TransportError> {
        self.link()?.blobs_missing(blobs).await
    }

    async fn blob_restores_told(&mut self, as_of_ms: Option<u64>) -> Result<u64, TransportError> {
        self.link()?.blob_restores_told(as_of_ms).await
    }
}
