//! `DELETE /api/v1/blobs/{blob_id}`: a device says that nothing names the blob
//! any more, and `POST /api/v1/blobs/{blob_id}/restore`: it is named again.

use super::{account, BlobIdPath};
use crate::api::error::ApiError;
use crate::api::ids::{parse_blob_id, parse_hex16};
use crate::api::signed::{Signed, SignedParts};
use crate::state::ServerState;
use crate::store::{NewTombstone, RemovalTerms};
use kynos::di::inject::Inject;
use kynos::extract::body::json::Json;
use kynos::extract::params::path::Path;
use serde::{Deserialize, Serialize};

/// `DELETE /api/v1/blobs/{blob_id}` request body: the op that removed the
/// blob, named by the cleartext routing head the relay already reads off every
/// op, and what the device knows of the time since.
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
#[serde(deny_unknown_fields)]
pub struct BlobDeleteRequest {
    /// The stream the removing op was published in, 32 lowercase hex.
    #[schema(pattern = "^[0-9a-f]{32}$")]
    pub stream_id: String,
    /// The device that published it — the op's routing `device_id`, as
    /// subscribe cursors spell it: 32 lowercase hex.
    #[schema(pattern = "^[0-9a-f]{32}$")]
    pub device_id: String,
    /// The op's `seq` from that device.
    pub seq: u64,
    /// How long ago the blob was removed, as far as the device can vouch for
    /// it, in ms: a removal made offline has been one since before the relay
    /// could hear of it.
    pub removed_for_ms: u64,
    /// Whether the retention period is over by the device's own clock. The
    /// relay lets nothing go while it says otherwise.
    pub period_over: bool,
}

/// `DELETE /api/v1/blobs/{blob_id}` response body.
///
/// Durations rather than times, so that no clock is compared with another.
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
#[serde(deny_unknown_fields)]
pub struct BlobDeleteResponse {
    /// How long until the retention period is over, in ms: `0` once it is.
    /// Asking again after that is what lets the ciphertext be collected.
    pub period_ends_in_ms: u64,
    /// Whether the relay holds the ciphertext now.
    pub held: bool,
    /// Whether the relay has let the ciphertext go, and this removal has been
    /// confirmed, so that no copy need be kept.
    pub collected: bool,
}

/// `POST /api/v1/blobs/{blob_id}/restore` response body.
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
#[serde(deny_unknown_fields)]
pub struct BlobRestoreResponse {
    /// Whether the relay holds the ciphertext, which nothing will now collect.
    /// `false` asks whoever has the chunks to upload them.
    pub held: bool,
    /// Whether it held it and let it go when the blob had been removed for
    /// long enough. With `held` it is `false`. Without, `false` says that the
    /// blob never arrived.
    pub erased: bool,
}

/// Say that a blob is removed: no attachment that is not deleted names it.
///
/// The first request starts the retention period. The ciphertext stays, and
/// stays readable, for all of it, and after it until a device asks again: only
/// that says that nobody has restored the blob meanwhile. The relay then lets
/// it go once every other device in use has been heard from since the period
/// ended (`docs/02-domain/attachments.md` §Deletion).
///
/// A blob the relay does not hold is answered like any other, so the answer is
/// no oracle for what another account holds.
#[kynos::delete("/api/v1/blobs/{blob_id}", operation_id = "deleteBlob")]
pub async fn delete(
    Inject(state): Inject<ServerState>,
    Path(path): Path<BlobIdPath>,
    Signed {
        caller,
        value: body,
    }: Signed<BlobDeleteRequest>,
) -> Result<kynos::response::status::Accepted<Json<BlobDeleteResponse>>, ApiError> {
    let blob = parse_blob_id(&path.blob_id.0)?;
    let stream_id = parse_hex16(&body.stream_id, "stream_id")?;
    let origin_device = parse_hex16(&body.device_id, "device_id")?;
    let retention = state.config.retention();
    let now_ms = state.clock.now_ms();
    let account_id = &caller.principal.account.account_id;
    let removal = state
        .store
        .mark_blob_removed(
            account_id,
            &NewTombstone {
                blob_key: blob,
                stream_id,
                origin_device,
                seq: body.seq,
                deleted_by: caller.device.as_ref().map(|d| d.device_id.clone()),
                removed_for_ms: body.removed_for_ms,
                period_over: body.period_over,
            },
            &RemovalTerms {
                now_ms,
                grace_ms: retention.gc_grace_ms,
                device_wait_ms: retention.removal_device_wait_ms,
                unsigned_wait_ms: retention.removal_unsigned_wait_ms,
                settle_ms: retention.gc_confirmed_ms,
            },
        )
        .await?;
    let held = !removal.collected
        && state
            .blobs
            .manifest(account(&caller), blob)
            .await?
            .is_some();
    tracing::info!(
        ev = "srv.blob.tombstoned",
        account_h = %crate::logging::account_h(account_id),
        blob_h = %crate::logging::id_h(&blob),
        "blob removed; collected once its retention period is over and confirmed"
    );
    Ok(kynos::response::status::Accepted::new(Json(
        BlobDeleteResponse {
            period_ends_in_ms: removal.period_ends_at_ms.saturating_sub(now_ms),
            held,
            collected: removal.collected,
        },
    )))
}

/// Call a blob's removal off: an attachment that names it was restored.
///
/// Asking twice, or for a blob nobody removed, is harmless, and says whether
/// the relay holds it.
///
/// The removal is called off before the manifest is read. The other order
/// could find the manifest, lose the blob to a collection pass running
/// alongside, and still answer that it is safe.
#[kynos::post("/api/v1/blobs/{blob_id}/restore", operation_id = "restoreBlob")]
pub async fn restore(
    Inject(state): Inject<ServerState>,
    Path(path): Path<BlobIdPath>,
    SignedParts(caller): SignedParts,
) -> Result<Json<BlobRestoreResponse>, ApiError> {
    let blob = parse_blob_id(&path.blob_id.0)?;
    let account_id = &caller.principal.account.account_id;
    let erased = state.store.restore_blob(account_id, &blob).await?;
    let held = !erased
        && state
            .blobs
            .manifest(account(&caller), blob)
            .await?
            .is_some();
    Ok(Json(BlobRestoreResponse { held, erased }))
}
