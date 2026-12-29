//! What a relay restored from a backup has forgotten, asked for and told again:
//! which devices are revoked, and which files it holds (ADR-0086 §6 and §7).

use std::collections::HashMap;

use base64::Engine as _;

use super::http::protocol;
use super::SseTransport;
use crate::transport::{DeviceStanding, DeviceStandings, ToldRevocation, TransportError};

/// The most devices the relay answers for in one request
/// (`crates/sunrise-server/src/api/standing.rs#MAX_STANDINGS`).
const DEVICES_PER_CALL: usize = 256;

/// The most blobs the relay answers for in one request
/// (`crates/sunrise-server/src/api/blobs/missing.rs#MAX_BLOBS_ASKED`).
const BLOBS_PER_CALL: usize = 128;

#[derive(serde::Deserialize)]
struct StandingsReply {
    devices: Vec<StandingReply>,
}

#[derive(serde::Deserialize)]
struct StandingReply {
    vault_device_id: String,
    standing: String,
}

#[derive(serde::Deserialize)]
struct ToldReply {
    revoked: bool,
}

#[derive(serde::Deserialize)]
struct MissingReply {
    missing: Vec<String>,
}

fn key(bytes: &[u8; 32]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

impl SseTransport {
    pub(super) async fn standings_of(
        &self,
        devices: &[[u8; 16]],
    ) -> Result<DeviceStandings, TransportError> {
        let mut out = DeviceStandings::new();
        for asked in devices.chunks(DEVICES_PER_CALL) {
            let names: HashMap<String, [u8; 16]> = asked
                .iter()
                .map(|id| (sunrise_id::crockford::encode_bytes(id), *id))
                .collect();
            let ids: Vec<&String> = names.keys().collect();
            let body = serde_json::json!({ "vault_device_ids": ids });
            let reply: StandingsReply = self.ask("/api/v1/devices/standing", body).await?;
            for device in reply.devices {
                let standing = match device.standing.as_str() {
                    "active" => DeviceStanding::Active,
                    "revoked" => DeviceStanding::Revoked,
                    "unknown" => DeviceStanding::Unknown,
                    _ => continue,
                };
                if let Some(id) = names.get(&device.vault_device_id) {
                    out.insert(*id, standing);
                }
            }
            // One left out would read as one the relay does not know.
            if asked.iter().any(|id| !out.contains_key(id)) {
                return Err(TransportError::Protocol(
                    "the relay did not answer for every device asked".to_owned(),
                ));
            }
        }
        Ok(out)
    }

    pub(super) async fn revoke_again(&self, told: &ToldRevocation) -> Result<bool, TransportError> {
        let vault_id = sunrise_id::crockford::encode_bytes(&told.device_id);
        let path = format!("/api/v1/devices/by-vault-id/{vault_id}/revocation");
        let body = serde_json::json!({
            "device_pub_s": told.device_key.as_ref().map(key),
            "revoked_by": key(&told.revoked_by),
            "revoked_at_ms": told.revoked_at_ms,
            "stream_id": hex::encode(told.stream_id),
            "device_id": hex::encode(told.maker),
            "seen_seq": told.seen_seq,
        });
        let reply: ToldReply = self.ask(&path, body).await?;
        Ok(reply.revoked)
    }

    pub(super) async fn missing_of(
        &self,
        blobs: &[[u8; 16]],
    ) -> Result<Vec<[u8; 16]>, TransportError> {
        let mut out = Vec::new();
        for asked in blobs.chunks(BLOBS_PER_CALL) {
            let ids: Vec<String> = asked
                .iter()
                .map(|id| format!("blb_{}", hex::encode(id)))
                .collect();
            let body = serde_json::json!({ "blob_ids": ids });
            let reply: MissingReply = self.ask("/api/v1/blobs/missing", body).await?;
            for name in reply.missing {
                let id = super::blobs::blob_id_of(&name)
                    .ok_or_else(|| TransportError::Protocol("a blob id is malformed".to_owned()))?;
                out.push(id);
            }
        }
        Ok(out)
    }

    /// POST `body` to a route a relay may be too old to have. Its own `404`
    /// names what was not found.
    async fn ask<R: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: serde_json::Value,
    ) -> Result<R, TransportError> {
        let reply = self.call("POST", path, Some(body)).await?;
        if reply.status.is_success() {
            return serde_json::from_slice(&reply.bytes).map_err(|e| protocol(&e));
        }
        let own = super::account::problem_code(&reply.bytes)
            .is_some_and(|code| code == "DEVICE_NOT_FOUND");
        if matches!(reply.status.as_u16(), 404 | 405) && !own {
            return Err(TransportError::Unsupported);
        }
        Err(self.refuse(&reply))
    }
}
