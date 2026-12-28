//! How far the relay's log reaches: what the driver compares with what this
//! vault has seen, before it sends anything (ADR-0086).

use super::http::protocol;
use super::SseTransport;
use crate::transport::{RelayHeads, TransportError};

/// The most streams the relay answers for in one request
/// (`crates/sunrise-server/src/api/sync/heads.rs#MAX_HEAD_STREAMS`).
const STREAMS_PER_CALL: usize = 512;

/// `POST /api/v1/sync/heads`'s reply. Local for the reason the `/sync` replies
/// in `session` are: a `seq` is a `u64`.
#[derive(serde::Deserialize)]
struct HeadsReply {
    streams: Vec<StreamHeadsReply>,
}

#[derive(serde::Deserialize)]
struct StreamHeadsReply {
    stream_id: String,
    heads: Vec<DeviceHeadReply>,
}

#[derive(serde::Deserialize)]
struct DeviceHeadReply {
    device_id: String,
    seq: u64,
}

fn id(hex_id: &str) -> Result<[u8; 16], TransportError> {
    let mut out = [0; 16];
    hex::decode_to_slice(hex_id, &mut out).map_err(|e| protocol(&e))?;
    Ok(out)
}

impl SseTransport {
    pub(super) async fn heads_of(
        &self,
        streams: &[[u8; 16]],
    ) -> Result<RelayHeads, TransportError> {
        let mut out = RelayHeads::new();
        for asked in streams.chunks(STREAMS_PER_CALL) {
            let ids: Vec<String> = asked.iter().map(hex::encode).collect();
            let body = serde_json::json!({ "streams": ids });
            let reply = self.call("POST", "/api/v1/sync/heads", Some(body)).await?;
            // The route answers 404 for nothing of its own, so this is a relay
            // from before it.
            if matches!(reply.status.as_u16(), 404 | 405) {
                return Err(TransportError::Unsupported);
            }
            if !reply.status.is_success() {
                return Err(self.refuse(&reply));
            }
            let parsed: HeadsReply =
                serde_json::from_slice(&reply.bytes).map_err(|e| protocol(&e))?;
            for stream in parsed.streams {
                let heads = stream
                    .heads
                    .iter()
                    .map(|h| Ok((id(&h.device_id)?, h.seq)))
                    .collect::<Result<_, TransportError>>()?;
                out.insert(id(&stream.stream_id)?, heads);
            }
            // A stream left out would read as one the relay holds nothing of.
            if asked.iter().any(|stream| !out.contains_key(stream)) {
                return Err(TransportError::Protocol(
                    "the relay did not answer for every stream asked".to_owned(),
                ));
            }
        }
        Ok(out)
    }
}
