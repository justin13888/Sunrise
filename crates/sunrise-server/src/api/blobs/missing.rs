//! `POST /api/v1/blobs/missing`: which of the files an account's devices hold
//! this relay does not, as one restored from a backup may not (ADR-0086 §7).

use super::account;
use crate::api::error::ApiError;
use crate::api::ids::{parse_blob_id, BlobId};
use crate::api::signed::Signed;
use crate::state::ServerState;
use kynos::di::inject::Inject;
use kynos::extract::body::json::Json;
use serde::{Deserialize, Serialize};

/// The most blobs one request may ask about. Each costs one read of the blob
/// store.
pub const MAX_BLOBS_ASKED: usize = 128;

/// `POST /api/v1/blobs/missing` request body.
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
#[serde(deny_unknown_fields)]
pub struct BlobsMissingRequest {
    /// The blobs asked about: `blb_` + 32 lowercase hex characters each. At
    /// most 128.
    pub blob_ids: Vec<BlobId>,
}

/// `POST /api/v1/blobs/missing` response body.
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
pub struct BlobsMissingResponse {
    /// Those of the blobs asked about that this relay does not hold for the
    /// account, in the order asked.
    pub missing: Vec<BlobId>,
}

/// Which of these blobs the relay does not hold.
///
/// A device asks about files it has whole and that attachments still name. Those
/// the relay lost are uploaded again. It changes nothing, and in particular
/// calls no removal off.
#[kynos::post("/api/v1/blobs/missing", operation_id = "missingBlobs")]
pub async fn missing(
    Inject(state): Inject<ServerState>,
    Signed {
        caller,
        value: body,
    }: Signed<BlobsMissingRequest>,
) -> Result<Json<BlobsMissingResponse>, ApiError> {
    if body.blob_ids.len() > MAX_BLOBS_ASKED {
        return Err(ApiError::validation("too many blobs in one request"));
    }
    let mut missing = Vec::new();
    for id in body.blob_ids {
        let blob = parse_blob_id(&id.0)?;
        let held = state.blobs.manifest(account(&caller), blob).await?;
        if held.is_none() {
            missing.push(id);
        }
    }
    Ok(Json(BlobsMissingResponse { missing }))
}
