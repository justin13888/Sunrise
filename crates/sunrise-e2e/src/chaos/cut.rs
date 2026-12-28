//! A link that breaks at one chosen message.
//!
//! [`Toxic`](super::toxic::Toxic) draws its faults at random; this one is told
//! where. A request counts as two messages, itself and its answer, so a test
//! that counts up from zero cuts a session everywhere it can end: before the
//! relay hears of something, and after it did but before the device knows.

use std::fmt;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use sunrise_core::BoxTransport;
use sunrise_sync::transport::{
    BlobChunk, BlobCommit, BlobRemoval, BlobRestored, RemovedBlob, Transport, TransportError,
};

/// A link that goes down for good after so many messages, whichever connection
/// they are on and whichever way they go.
pub struct Cut {
    link: BoxTransport,
    left: Arc<AtomicI64>,
}

impl Cut {
    /// `link`, while `left` is above zero. Every connection a test opens shares
    /// one count, so that it is the session that breaks and not one of them.
    #[must_use]
    pub fn new(link: BoxTransport, left: Arc<AtomicI64>) -> Self {
        Self { link, left }
    }

    fn message(&self) -> Result<(), TransportError> {
        if self.left.fetch_sub(1, Ordering::SeqCst) > 0 {
            return Ok(());
        }
        Err(TransportError::Unavailable("cut off".into()))
    }

    /// Lose the request, or let it through and lose the answer.
    fn answer<T>(&self, answer: Result<T, TransportError>) -> Result<T, TransportError> {
        self.message()?;
        answer
    }
}

#[async_trait]
impl Transport for Cut {
    async fn send_frame(&mut self, frame: Vec<u8>) -> Result<(), TransportError> {
        self.message()?;
        let sent = self.link.send_frame(frame).await;
        self.answer(sent)
    }
    async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        let frame = self.link.recv_frame().await;
        self.answer(frame)
    }
    async fn close(&mut self) -> Result<(), TransportError> {
        self.link.close().await
    }
    async fn blob_fetch_chunk(
        &mut self,
        blob_id: &[u8; 16],
        chunk_idx: u32,
        grant: Option<&[u8; 16]>,
    ) -> Result<BlobChunk, TransportError> {
        self.message()?;
        let chunk = self.link.blob_fetch_chunk(blob_id, chunk_idx, grant).await;
        self.answer(chunk)
    }
    async fn blob_init(
        &mut self,
        stream_id: &[u8; 16],
        chunk_count: u32,
        size_bytes: u64,
    ) -> Result<String, TransportError> {
        self.message()?;
        let id = self.link.blob_init(stream_id, chunk_count, size_bytes);
        let id = id.await;
        self.answer(id)
    }
    async fn blob_upload_status(
        &mut self,
        upload_id: &str,
    ) -> Result<Option<Vec<u32>>, TransportError> {
        self.message()?;
        let held = self.link.blob_upload_status(upload_id).await;
        self.answer(held)
    }
    async fn blob_put_chunk(
        &mut self,
        upload_id: &str,
        chunk_idx: u32,
        bytes: &[u8],
    ) -> Result<(), TransportError> {
        self.message()?;
        let put = self.link.blob_put_chunk(upload_id, chunk_idx, bytes).await;
        self.answer(put)
    }
    async fn blob_finalize(
        &mut self,
        upload_id: &str,
        ciphertext_hash: &[u8; 32],
        chunk_hashes: &[[u8; 32]],
    ) -> Result<BlobCommit, TransportError> {
        self.message()?;
        let done = self
            .link
            .blob_finalize(upload_id, ciphertext_hash, chunk_hashes)
            .await;
        self.answer(done)
    }
    async fn blob_delete(
        &mut self,
        blob_id: &[u8; 16],
        removed: &RemovedBlob,
    ) -> Result<BlobRemoval, TransportError> {
        self.message()?;
        let said = self.link.blob_delete(blob_id, removed).await;
        self.answer(said)
    }
    async fn blob_restore(&mut self, blob_id: &[u8; 16]) -> Result<BlobRestored, TransportError> {
        self.message()?;
        let said = self.link.blob_restore(blob_id).await;
        self.answer(said)
    }
    async fn blobs_missing(&mut self, blobs: &[[u8; 16]]) -> Result<Vec<[u8; 16]>, TransportError> {
        self.message()?;
        let said = self.link.blobs_missing(blobs).await;
        self.answer(said)
    }

    async fn blob_restores_told(&mut self, as_of_ms: Option<u64>) -> Result<u64, TransportError> {
        self.message()?;
        let said = self.link.blob_restores_told(as_of_ms).await;
        self.answer(said)
    }
    fn blob_channel(&self, bearer: Option<&str>) -> Option<Box<dyn Transport>> {
        let link = self.link.blob_channel(bearer)?;
        let left = self.left.clone();
        Some(Box::new(Self { link, left }))
    }
}

impl fmt::Debug for Cut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cut")
            .field("left", &self.left)
            .finish_non_exhaustive()
    }
}
