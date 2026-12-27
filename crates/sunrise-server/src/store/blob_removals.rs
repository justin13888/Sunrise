//! [`BlobRemovals`]: the part of [`MetadataStore`](super::MetadataStore) that
//! follows a removed blob from its mark to its collection, over the states
//! `store::tombstones` describes.

use super::{BlobRemoval, MetadataError, NewTombstone, RemovalTerms, Store};

/// The removals of an account's blobs.
#[async_trait::async_trait]
pub trait BlobRemovals: Send + Sync {
    /// [`Store::mark_blob_removed`].
    async fn mark_blob_removed(
        &self,
        account_id: &str,
        t: &NewTombstone,
        terms: &RemovalTerms,
    ) -> Result<BlobRemoval, MetadataError>;
    /// [`Store::restore_blob`].
    async fn restore_blob(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
        grace_ms: u64,
    ) -> Result<bool, MetadataError>;
    /// [`Store::restores_told`].
    async fn restores_told(&self, device_id: &str, as_of_ms: u64) -> Result<(), MetadataError>;
    /// [`Store::admit_blob`].
    async fn admit_blob(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
        claimed_since_ms: u64,
    ) -> Result<bool, MetadataError>;
    /// [`Store::claim_blob`].
    async fn claim_blob(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
        confirmed_by_ms: u64,
        claimed_since_ms: u64,
    ) -> Result<bool, MetadataError>;
    /// [`Store::blob_collected`].
    async fn blob_collected(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
    ) -> Result<(), MetadataError>;
    /// [`Store::collectable_blobs`].
    async fn collectable_blobs(
        &self,
        confirmed_by_ms: u64,
        claimed_since_ms: u64,
    ) -> Result<Vec<(String, [u8; 16])>, MetadataError>;
}

#[async_trait::async_trait]
impl BlobRemovals for Store {
    async fn mark_blob_removed(
        &self,
        account_id: &str,
        t: &NewTombstone,
        terms: &RemovalTerms,
    ) -> Result<BlobRemoval, MetadataError> {
        Ok(Self::mark_blob_removed(self, account_id, t, terms)?)
    }
    async fn restore_blob(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
        grace_ms: u64,
    ) -> Result<bool, MetadataError> {
        Ok(Self::restore_blob(
            self, account_id, blob_key, now_ms, grace_ms,
        )?)
    }
    async fn restores_told(&self, device_id: &str, as_of_ms: u64) -> Result<(), MetadataError> {
        Ok(Self::restores_told(self, device_id, as_of_ms)?)
    }
    async fn admit_blob(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
        claimed_since_ms: u64,
    ) -> Result<bool, MetadataError> {
        Ok(Self::admit_blob(
            self,
            account_id,
            blob_key,
            now_ms,
            claimed_since_ms,
        )?)
    }
    async fn claim_blob(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
        confirmed_by_ms: u64,
        claimed_since_ms: u64,
    ) -> Result<bool, MetadataError> {
        Ok(Self::claim_blob(
            self,
            account_id,
            blob_key,
            now_ms,
            confirmed_by_ms,
            claimed_since_ms,
        )?)
    }
    async fn blob_collected(
        &self,
        account_id: &str,
        blob_key: &[u8; 16],
        now_ms: u64,
    ) -> Result<(), MetadataError> {
        Ok(Self::blob_collected(self, account_id, blob_key, now_ms)?)
    }
    async fn collectable_blobs(
        &self,
        confirmed_by_ms: u64,
        claimed_since_ms: u64,
    ) -> Result<Vec<(String, [u8; 16])>, MetadataError> {
        Ok(Self::collectable_blobs(
            self,
            confirmed_by_ms,
            claimed_since_ms,
        )?)
    }
}
