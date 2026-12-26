//! [`FsBlobs`] as a [`BlobBackend`]: every operation of [`Tree`], on the
//! runtime's blocking threads.
//!
//! A chunk write ends in an `fsync`, which takes milliseconds on a good disk
//! and far longer on a busy one, and a `finalize` does hundreds in a row. On
//! an async worker that is time in which every session the worker carries is
//! sent nothing.

use std::path::Path;

use super::{FsBlobs, Tree};
use crate::blob::{
    AccountKey, AccountTree, BackupTotals, BlobBackend, BlobError, BlobUsage, CommittedManifest,
    DiskSpace, Manifest, StaleUpload,
};

impl FsBlobs {
    /// Run `work` over the tree where it may block.
    async fn off_worker<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Tree) -> Result<T, BlobError> + Send + 'static,
    ) -> Result<T, BlobError> {
        let tree = self.tree.clone();
        tokio::task::spawn_blocking(move || work(&tree))
            .await
            .map_err(|e| BlobError::Unavailable(e.to_string()))?
    }
}

#[async_trait::async_trait]
impl BlobBackend for FsBlobs {
    async fn open_upload(
        &self,
        account: AccountKey,
        upload: [u8; 16],
        opened_at_ms: u64,
    ) -> Result<(), BlobError> {
        self.off_worker(move |t| t.open_upload(account, upload, opened_at_ms))
            .await
    }

    async fn upload_opened_at(
        &self,
        account: AccountKey,
        upload: [u8; 16],
    ) -> Result<Option<u64>, BlobError> {
        self.off_worker(move |t| t.upload_opened_at(account, upload))
            .await
    }

    async fn put_pending(
        &self,
        account: AccountKey,
        upload: [u8; 16],
        idx: u32,
        bytes: &[u8],
    ) -> Result<(), BlobError> {
        let bytes = bytes.to_vec();
        self.off_worker(move |t| t.put_pending(account, upload, idx, &bytes))
            .await
    }

    async fn get_pending(
        &self,
        account: AccountKey,
        upload: [u8; 16],
        idx: u32,
    ) -> Result<Option<Vec<u8>>, BlobError> {
        self.off_worker(move |t| t.get_pending(account, upload, idx))
            .await
    }

    async fn pending_chunks(
        &self,
        account: AccountKey,
        upload: [u8; 16],
    ) -> Result<Option<Vec<u32>>, BlobError> {
        self.off_worker(move |t| t.pending_chunks(account, upload))
            .await
    }

    async fn discard_upload(&self, account: AccountKey, upload: [u8; 16]) -> Result<(), BlobError> {
        self.off_worker(move |t| t.discard_upload(account, upload))
            .await
    }

    async fn put_committed(
        &self,
        account: AccountKey,
        blob: [u8; 16],
        idx: u32,
        bytes: &[u8],
    ) -> Result<(), BlobError> {
        let bytes = bytes.to_vec();
        self.off_worker(move |t| t.put_committed(account, blob, idx, &bytes))
            .await
    }

    async fn write_manifest(
        &self,
        account: AccountKey,
        blob: [u8; 16],
        manifest: Manifest,
    ) -> Result<(), BlobError> {
        self.off_worker(move |t| t.write_manifest(account, blob, manifest))
            .await
    }

    async fn manifest(
        &self,
        account: AccountKey,
        blob: [u8; 16],
    ) -> Result<Option<Manifest>, BlobError> {
        self.off_worker(move |t| t.manifest(account, blob)).await
    }

    async fn has_all(
        &self,
        account: AccountKey,
        blob: [u8; 16],
        chunk_count: u32,
    ) -> Result<bool, BlobError> {
        self.off_worker(move |t| t.has_all(account, blob, chunk_count))
            .await
    }

    async fn get_committed(
        &self,
        account: AccountKey,
        blob: [u8; 16],
        idx: u32,
    ) -> Result<Option<Vec<u8>>, BlobError> {
        self.off_worker(move |t| t.get_committed(account, blob, idx))
            .await
    }

    async fn delete_committed(&self, account: AccountKey, blob: [u8; 16]) -> Result<(), BlobError> {
        self.off_worker(move |t| t.delete_committed(account, blob))
            .await
    }

    async fn erase_account(&self, account: AccountKey) -> Result<(), BlobError> {
        self.off_worker(move |t| t.erase_account(account)).await
    }

    async fn stale_uploads(&self, now_ms: u64, ttl_ms: u64) -> Result<Vec<StaleUpload>, BlobError> {
        self.off_worker(move |t| Ok(t.stale_uploads(now_ms, ttl_ms)))
            .await
    }

    async fn remove_upload(&self, upload: &StaleUpload) -> Result<(), BlobError> {
        let upload = upload.clone();
        self.off_worker(move |t| t.remove_upload(&upload)).await
    }

    async fn stale_account_trees(
        &self,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Result<Vec<AccountTree>, BlobError> {
        self.off_worker(move |t| Ok(t.stale_account_trees(now_ms, ttl_ms)))
            .await
    }

    async fn remove_account_tree(&self, tree: AccountTree) -> Result<(), BlobError> {
        self.off_worker(move |t| t.remove_account_tree(tree)).await
    }

    async fn committed_manifests(&self) -> Result<Vec<CommittedManifest>, BlobError> {
        self.off_worker(move |t| t.committed_manifests()).await
    }

    async fn usage(&self) -> Result<BlobUsage, BlobError> {
        self.off_worker(move |t| Ok(t.usage())).await
    }

    async fn probe(&self) -> Result<(), BlobError> {
        self.off_worker(move |t| t.probe()).await
    }

    async fn disk_space(&self) -> Result<Option<DiskSpace>, BlobError> {
        self.off_worker(move |t| t.disk_space()).await
    }

    async fn backup_to(&self, dest: &Path) -> Result<BackupTotals, BlobError> {
        let dest = dest.to_path_buf();
        self.off_worker(move |t| t.backup_to(&dest)).await
    }

    fn location(&self) -> String {
        self.tree.root.display().to_string()
    }
}
