//! A relay put back from a backup hears again of the devices that were revoked
//! since (ADR-0086 §6).
//!
//! `POST /devices/standing` says which devices this relay serves, and
//! `POST /devices/by-vault-id/{id}/revocation` tells it that one of them is
//! revoked, by a device that knows so and need not be the one that did it.

use std::collections::HashMap;

use crate::account_ns::account_key;
use crate::api::devices::{is_ed25519_pub, VaultDeviceIdPath};
use crate::api::error::{codes, ApiError};
use crate::api::ids::parse_hex16;
use crate::api::signed::Signed;
use crate::op_sig::{device_id_of, key_bytes};
use crate::state::ServerState;
use crate::store::{MetadataError, Retold, RetoldRevocation, SignedBy, Standing};
use kynos::di::inject::Inject;
use kynos::extract::body::json::Json;
use kynos::extract::params::path::Path;
use serde::{Deserialize, Serialize};

/// The most devices one request may ask about.
pub const MAX_STANDINGS: usize = 256;

/// `POST /api/v1/devices/standing` request body.
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
#[serde(deny_unknown_fields)]
pub struct StandingRequest {
    /// The devices asked about, each by the id it answers to inside the vault:
    /// Crockford base-32 of 16 bytes. At most 256.
    pub vault_device_ids: Vec<String>,
}

/// What this relay does with a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, kynos::Schema)]
#[serde(rename_all = "snake_case")]
pub enum StandingState {
    /// It serves the device.
    Active,
    /// It refuses the device: it was revoked.
    Revoked,
    /// It knows no device with that id. One may still register.
    Unknown,
}

/// One device's standing.
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
pub struct DeviceStanding {
    /// The id asked about.
    pub vault_device_id: String,
    /// What this relay does with it.
    pub standing: StandingState,
}

/// `POST /api/v1/devices/standing` response body.
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
pub struct StandingResponse {
    /// The devices asked about, in the order asked.
    pub devices: Vec<DeviceStanding>,
}

/// `POST /api/v1/devices/by-vault-id/{vault_device_id}/revocation` request body.
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
#[serde(deny_unknown_fields)]
pub struct RevocationRequest {
    /// The revoked device's Ed25519 signing key, base64url no-pad, where the
    /// caller knows it. A relay that has no device with the id then keeps the
    /// key out as well.
    #[serde(default)]
    pub device_pub_s: Option<String>,
    /// The Ed25519 signing key, base64url no-pad, of the device that made the
    /// revocation. Only that device may have it undone.
    pub revoked_by: String,
    /// When it was made, by that device's clock, milliseconds since the epoch.
    pub revoked_at_ms: u64,
    /// The op stream the revocation is in, 32 lowercase hex characters.
    #[schema(pattern = "^[0-9a-f]{32}$")]
    pub stream_id: String,
    /// The device that made it, as ops name it: 32 lowercase hex characters. It
    /// is the id derived from `revoked_by`.
    #[schema(pattern = "^[0-9a-f]{32}$")]
    pub device_id: String,
    /// How far the caller has applied that device's ops in that stream: the
    /// highest `seq` below which it lacks none.
    pub seen_seq: u64,
}

/// `POST /api/v1/devices/by-vault-id/{vault_device_id}/revocation` response body.
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
pub struct RevocationResponse {
    /// Whether this relay refuses the device now. `false` says that its log has
    /// an op the revoking device wrote above `seen_seq`, which may be the one that
    /// withdraws the revocation: nothing changed, and the caller asks again once
    /// it has applied that op.
    pub revoked: bool,
}

fn check_vault_id(id: &str) -> Result<(), ApiError> {
    sunrise_id::crockford::decode_str(id)
        .map(|_| ())
        .map_err(|_| ApiError::validation("a vault device id is 26 Crockford base-32 characters"))
}

/// Which of the account's devices this relay serves.
///
/// A device asks about those its vault knows to be revoked or taken back. A
/// relay restored from a backup answers from the backup, and what differs from
/// the vault is what it has to be told again.
#[kynos::post("/api/v1/devices/standing", operation_id = "deviceStanding")]
pub async fn standing(
    Inject(state): Inject<ServerState>,
    Signed {
        caller,
        value: body,
    }: Signed<StandingRequest>,
) -> Result<Json<StandingResponse>, ApiError> {
    if body.vault_device_ids.len() > MAX_STANDINGS {
        return Err(ApiError::validation("too many devices in one request"));
    }
    for id in &body.vault_device_ids {
        check_vault_id(id)?;
    }
    let standings: HashMap<String, Standing> = state
        .store
        .device_standings(&caller.principal.account.account_id, &body.vault_device_ids)
        .await?;
    let devices = body
        .vault_device_ids
        .into_iter()
        .map(|id| DeviceStanding {
            standing: match standings.get(&id) {
                Some(Standing::Active) => StandingState::Active,
                Some(Standing::Revoked) => StandingState::Revoked,
                Some(Standing::Unknown) | None => StandingState::Unknown,
            },
            vault_device_id: id,
        })
        .collect();
    Ok(Json(StandingResponse { devices }))
}

/// Tell the relay again that a device is revoked, for the device that did it.
///
/// Any device of the account may, once it has read the revocation. That gives it
/// nothing `DELETE` does not, and it need sign no more than for that: it could
/// revoke the device itself. The key recorded as the revoker's is the one named and not the
/// caller's, so it is still the device that made the revocation, and no other,
/// that can have it undone (ADR-0056 §5).
///
/// It is safe to repeat, in any order and by any number of devices. Rows that
/// are revoked already stay as they are. An older revocation does not undo a
/// withdrawal: the device that withdraws one sends the op that says so before it
/// asks for the reinstatement, and `seen_seq` shows whether the caller has read
/// that far. Where it has not, nothing changes and `revoked` is `false`. Only an
/// op the revoking device signed is held against the caller, and nothing is held
/// against that device itself.
///
/// A device this relay has no row of is recorded as revoked, where its key is
/// given, so it cannot register again.
#[kynos::post(
    "/api/v1/devices/by-vault-id/{vault_device_id}/revocation",
    operation_id = "tellRevocation"
)]
pub async fn tell_revocation(
    Inject(state): Inject<ServerState>,
    Path(path): Path<VaultDeviceIdPath>,
    Signed {
        caller,
        value: body,
    }: Signed<RevocationRequest>,
) -> Result<Json<RevocationResponse>, ApiError> {
    check_vault_id(&path.vault_device_id)?;
    for key in body.device_pub_s.iter().chain([&body.revoked_by]) {
        if !is_ed25519_pub(key) {
            return Err(ApiError::validation(
                "a device key is a base64url no-pad Ed25519 public key",
            ));
        }
    }
    let maker_key = key_bytes(&body.revoked_by)
        .filter(|key| {
            parse_hex16(&body.device_id, "device_id").is_ok_and(|id| id == device_id_of(key))
        })
        .ok_or_else(|| ApiError::validation("device_id is not the id of the key in revoked_by"))?;
    let stream_id = parse_hex16(&body.stream_id, "stream_id")?;
    // The rule of `revoke_by_vault_id`, for each name the caller has.
    if caller.device.as_ref().is_some_and(|device| {
        device.vault_device_id.as_deref() == Some(path.vault_device_id.as_str())
            || body.device_pub_s.as_deref() == Some(device.device_pub_s.as_str())
    }) {
        return Err(ApiError::forbidden(
            codes::AUTH_DEVICE_NOT_OWNER,
            "a device cannot revoke itself; revoke it from another paired device",
        ));
    }

    // Not later than the caller's own clock says it is, or this relay's where it
    // does not sign. A time far ahead would refuse the reinstatement until then.
    // Whole seconds, as a `Date` has, so that one signed after the revocation is
    // later.
    let now_ms = state.clock.now_ms();
    let latest_ms = caller.signed_at_ms.unwrap_or(now_ms);
    let at_ms = body.revoked_at_ms.min(latest_ms) / 1000 * 1000;
    let told = RetoldRevocation {
        vault_device_id: &path.vault_device_id,
        device_pub_s: body.device_pub_s.as_deref(),
        revoked_by: SignedBy {
            key: &body.revoked_by,
            at_ms,
        },
        log: (account_key(&caller.principal.account.account_id), stream_id),
        maker_key,
        by_maker: caller
            .device
            .as_ref()
            .is_some_and(|device| key_bytes(&device.device_pub_s) == Some(maker_key)),
        seen_seq: body.seen_seq,
    };
    let retold = state
        .store
        .revoke_devices_again(&caller.principal.account.account_id, &told, now_ms)
        .await
        .map_err(|e| match e {
            MetadataError::NotFound => ApiError::not_found(
                codes::DEVICE_NOT_FOUND,
                "no device on this account carries that vault device id, and its key was not given",
            ),
            other => other.into(),
        })?;
    match retold {
        Retold::Revoked(0) => {}
        Retold::Revoked(_) => state.metrics.incr("sunrise_devices_revoke_total"),
        Retold::Behind => tracing::warn!(
            ev = "srv.device.revocation_behind",
            account_h = %crate::logging::account_h(&caller.principal.account.account_id),
            device_h = %crate::logging::id_h(&device_id_of(&maker_key)),
            "a device told of a revocation without having read all that its maker wrote; the \
             device it names is served until that is read, or its maker tells it"
        ),
    }
    Ok(Json(RevocationResponse {
        revoked: matches!(retold, Retold::Revoked(_)),
    }))
}

#[cfg(test)]
#[path = "standing_tests.rs"]
mod tests;
