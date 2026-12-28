//! How far the relay's log reaches, per device, so that a device can tell a
//! relay that lost history (ADR-0086).
//!
//! Nothing else on this surface says it. `POST /sync/subscribe` is told a
//! cursor past the end of the log and replays nothing, which is what a relay
//! that is up to date does too, and an acknowledged op leaves the client's
//! outbox for good. So a relay put back from a backup looked healthy to every
//! device, and the ops it had lost were never sent again.

use super::credential::{resolve, SessionHeader};
use crate::api::error::ApiError;
use crate::api::ids::parse_hex16;
use crate::api::ratelimit::policy::Budget;
use crate::api::ratelimit::Throttled;
use crate::api::signed::Signed;
use crate::state::ServerState;
use kynos::di::inject::Inject;
use kynos::extract::body::json::Json;
use kynos::extract::params::header::Headers;
use serde::{Deserialize, Serialize};

/// The most streams one request may ask about. Each costs one indexed read.
pub const MAX_HEAD_STREAMS: usize = 512;

/// `POST /api/v1/sync/heads` request body.
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
pub struct HeadsRequest {
    /// The caller's own streams to report on, each 32 lowercase hex
    /// characters. At most 512.
    pub streams: Vec<String>,
}

/// The highest op of one device a stream has ever held here.
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
pub struct DeviceHead {
    /// The originating device, 32 lowercase hex characters.
    #[schema(pattern = "^[0-9a-f]{32}$")]
    pub device_id: String,
    /// The highest `seq` the relay stores of it, or stored and evicted.
    pub seq: u64,
}

/// One stream's heads.
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
pub struct StreamHeads {
    /// The stream, 32 lowercase hex characters.
    #[schema(pattern = "^[0-9a-f]{32}$")]
    pub stream_id: String,
    /// One entry per device with an op in the stream, in device order. A device
    /// left out has never had one here.
    pub heads: Vec<DeviceHead>,
}

/// `POST /api/v1/sync/heads` response body.
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
pub struct HeadsResponse {
    /// The streams asked for, in the order asked.
    pub streams: Vec<StreamHeads>,
}

/// How far each stream's log reaches, per originating device.
///
/// A device compares this with what it knows the relay to have held: the ops
/// the relay acknowledged, and those it delivered. A relay that reports less
/// lost them, as one restored from a backup has, and the device sends its own
/// again. Ask before sending anything in a session: a head is a maximum, so an
/// op sent since hides a gap below it.
///
/// An evicted op still counts: retention is not loss.
#[kynos::post("/api/v1/sync/heads", operation_id = "streamHeads")]
pub async fn stream_heads(
    Inject(state): Inject<ServerState>,
    Headers(header): Headers<SessionHeader>,
    Signed {
        caller,
        value: body,
    }: Signed<HeadsRequest>,
) -> Result<Json<HeadsResponse>, Throttled> {
    let now_ms = state.clock.now_ms();
    state
        .limiter
        .charge(
            &state,
            "/api/v1/sync/heads",
            Budget::SyncRequests,
            &caller,
            1,
        )
        .await?;
    let (_, session) = resolve(&state, &header, &caller, now_ms).await?;
    if body.streams.len() > MAX_HEAD_STREAMS {
        return Err(ApiError::validation("too many streams in one request").into());
    }
    let mut streams = Vec::with_capacity(body.streams.len());
    for stream in body.streams {
        let stream_id = parse_hex16(&stream, "stream_id")?;
        let mut heads: Vec<_> = state
            .store
            .relay_device_heads((session.account, stream_id))
            .await
            .map_err(ApiError::from)?
            .into_iter()
            .collect();
        heads.sort_unstable();
        streams.push(StreamHeads {
            stream_id: stream,
            heads: heads
                .into_iter()
                .map(|(device, seq)| DeviceHead {
                    device_id: hex::encode(device),
                    seq,
                })
                .collect(),
        });
    }
    Ok(Json(HeadsResponse { streams }))
}
