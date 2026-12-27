//! A blob store, timed.
//!
//! Every backend is wrapped in [`MeteredBlobs`] where the relay's state is
//! built, so a call site cannot forget the metric and a new backend has it
//! from the start.

use std::path::Path;
use std::sync::Arc;

use super::{
    AccountKey, AccountTree, BackupTotals, BlobBackend, BlobError, BlobUsage, CommittedManifest,
    DiskSpace, Manifest, StaleUpload,
};
use crate::Metrics;

/// A [`BlobBackend`] that times each call of the one it wraps in
/// `sunrise_blob_store_duration_seconds`, by what kind of call it was and
/// whether the store did it.
#[derive(Debug)]
pub struct MeteredBlobs {
    inner: Arc<dyn BlobBackend>,
    metrics: Metrics,
}

impl MeteredBlobs {
    /// `inner`, timed in `metrics`.
    #[must_use]
    pub fn new(inner: Arc<dyn BlobBackend>, metrics: Metrics) -> Self {
        Self { inner, metrics }
    }

    async fn timed<T>(
        &self,
        kind: &'static str,
        call: impl std::future::Future<Output = Result<T, BlobError>> + Send,
    ) -> Result<T, BlobError> {
        let started = tokio::time::Instant::now();
        let out = call.await;
        let result = match &out {
            // The store answered; the upload the client named is not open.
            Ok(_) | Err(BlobError::UploadNotOpen) => "ok",
            Err(BlobError::Unavailable(_) | BlobError::Corrupt(_)) => "failed",
        };
        self.metrics.observe(
            "sunrise_blob_store_duration_seconds",
            &[("kind", kind), ("result", result)],
            crate::metrics::LATENCY_BUCKETS,
            started.elapsed().as_secs_f64(),
        );
        out
    }
}

#[async_trait::async_trait]
impl BlobBackend for MeteredBlobs {
    async fn open_upload(
        &self,
        account: AccountKey,
        upload: [u8; 16],
        opened_at_ms: u64,
    ) -> Result<(), BlobError> {
        self.timed(
            "write",
            self.inner.open_upload(account, upload, opened_at_ms),
        )
        .await
    }
    async fn upload_opened_at(
        &self,
        account: AccountKey,
        upload: [u8; 16],
    ) -> Result<Option<u64>, BlobError> {
        self.timed("read", self.inner.upload_opened_at(account, upload))
            .await
    }
    async fn put_pending(
        &self,
        account: AccountKey,
        upload: [u8; 16],
        idx: u32,
        bytes: &[u8],
    ) -> Result<(), BlobError> {
        self.timed("write", self.inner.put_pending(account, upload, idx, bytes))
            .await
    }
    async fn get_pending(
        &self,
        account: AccountKey,
        upload: [u8; 16],
        idx: u32,
    ) -> Result<Option<Vec<u8>>, BlobError> {
        self.timed("read", self.inner.get_pending(account, upload, idx))
            .await
    }
    async fn pending_chunks(
        &self,
        account: AccountKey,
        upload: [u8; 16],
    ) -> Result<Option<Vec<u32>>, BlobError> {
        self.timed("read", self.inner.pending_chunks(account, upload))
            .await
    }
    async fn discard_upload(&self, account: AccountKey, upload: [u8; 16]) -> Result<(), BlobError> {
        self.timed("delete", self.inner.discard_upload(account, upload))
            .await
    }
    async fn put_committed(
        &self,
        account: AccountKey,
        blob: [u8; 16],
        idx: u32,
        bytes: &[u8],
    ) -> Result<(), BlobError> {
        self.timed("write", self.inner.put_committed(account, blob, idx, bytes))
            .await
    }
    async fn write_manifest(
        &self,
        account: AccountKey,
        blob: [u8; 16],
        manifest: Manifest,
    ) -> Result<(), BlobError> {
        self.timed("write", self.inner.write_manifest(account, blob, manifest))
            .await
    }
    async fn manifest(
        &self,
        account: AccountKey,
        blob: [u8; 16],
    ) -> Result<Option<Manifest>, BlobError> {
        self.timed("read", self.inner.manifest(account, blob)).await
    }
    async fn has_all(
        &self,
        account: AccountKey,
        blob: [u8; 16],
        chunk_count: u32,
    ) -> Result<bool, BlobError> {
        self.timed("read", self.inner.has_all(account, blob, chunk_count))
            .await
    }
    async fn get_committed(
        &self,
        account: AccountKey,
        blob: [u8; 16],
        idx: u32,
    ) -> Result<Option<Vec<u8>>, BlobError> {
        self.timed("read", self.inner.get_committed(account, blob, idx))
            .await
    }
    async fn delete_committed(&self, account: AccountKey, blob: [u8; 16]) -> Result<(), BlobError> {
        self.timed("delete", self.inner.delete_committed(account, blob))
            .await
    }
    async fn erase_account(&self, account: AccountKey) -> Result<(), BlobError> {
        self.timed("delete", self.inner.erase_account(account))
            .await
    }
    async fn stale_uploads(&self, now_ms: u64, ttl_ms: u64) -> Result<Vec<StaleUpload>, BlobError> {
        self.timed("list", self.inner.stale_uploads(now_ms, ttl_ms))
            .await
    }
    async fn remove_upload(&self, upload: &StaleUpload) -> Result<(), BlobError> {
        self.timed("delete", self.inner.remove_upload(upload)).await
    }
    async fn stale_account_trees(
        &self,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Result<Vec<AccountTree>, BlobError> {
        self.timed("list", self.inner.stale_account_trees(now_ms, ttl_ms))
            .await
    }
    async fn remove_account_tree(&self, tree: AccountTree) -> Result<(), BlobError> {
        self.timed("delete", self.inner.remove_account_tree(tree))
            .await
    }
    async fn committed_manifests(&self) -> Result<Vec<CommittedManifest>, BlobError> {
        self.timed("list", self.inner.committed_manifests()).await
    }
    async fn usage(&self) -> Result<BlobUsage, BlobError> {
        self.timed("list", self.inner.usage()).await
    }
    async fn probe(&self) -> Result<(), BlobError> {
        self.timed("probe", self.inner.probe()).await
    }
    async fn disk_space(&self) -> Result<Option<DiskSpace>, BlobError> {
        self.timed("probe", self.inner.disk_space()).await
    }
    async fn backup_to(&self, dest: &Path) -> Result<BackupTotals, BlobError> {
        self.timed("backup", self.inner.backup_to(dest)).await
    }

    fn location(&self) -> String {
        self.inner.location()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blob::FsBlobs;

    fn count(metrics: &Metrics, kind: &str, result: &str) -> u64 {
        metrics.histogram_count(
            "sunrise_blob_store_duration_seconds",
            &[("kind", kind), ("result", result)],
        )
    }

    /// The wrapper changes no answer the backend owes.
    #[tokio::test]
    async fn a_metered_store_passes_the_conformance_suite() {
        let dir = tempfile::tempdir().unwrap();
        let metrics = Metrics::new();
        let blobs = MeteredBlobs::new(Arc::new(FsBlobs::new(dir.path())), metrics.clone());
        crate::blob::conformance::run(&blobs).await;
        assert!(count(&metrics, "write", "ok") > 0);
        assert!(count(&metrics, "read", "ok") > 0);
    }

    /// A store that cannot write is a failure; a chunk for an upload nobody
    /// opened is the client's mistake and is not.
    #[tokio::test]
    async fn only_the_stores_own_failures_count_as_failed() {
        let dir = tempfile::tempdir().unwrap();
        let metrics = Metrics::new();
        let file = dir.path().join("not-a-directory");
        std::fs::write(&file, b"x").unwrap();
        let broken = MeteredBlobs::new(Arc::new(FsBlobs::new(&file)), metrics.clone());
        broken.probe().await.unwrap_err();
        assert_eq!(count(&metrics, "probe", "failed"), 1);

        let blobs = MeteredBlobs::new(Arc::new(FsBlobs::new(dir.path())), metrics.clone());
        let refused = blobs.put_pending([1; 16], [2; 16], 0, b"x").await;
        assert!(matches!(refused, Err(BlobError::UploadNotOpen)));
        assert_eq!(count(&metrics, "write", "failed"), 0);
    }
}
