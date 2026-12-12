//! Telling the relay this device's new name.
//!
//! A device registers under the name its own `DeviceCert` carries, and
//! `Command::RenameDevice` re-issues that cert under a new one. The account's
//! device lists follow the cert by sync; the relay's label followed nothing
//! until `PUT /api/v1/devices/me/nickname` existed (#1401). This is its
//! caller, over the generated client like every other route here.
//!
//! The route is signed, and the device it renames is the one whose signature
//! verified, so there is no id in the body to aim it elsewhere. The signature
//! covers the canonical form of the body value, through
//! [`sunrise_http_sig::sign_with`], for the reason `crate::push` gives.

use crate::api::{self, RenameDeviceParams};

/// The route this module calls, exactly as the relay sees it in the request
/// target the signature covers.
const RENAME_PATH: &str = "/api/v1/devices/me/nickname";

/// Why the relay's label was not changed.
///
/// Two arms for the reason [`crate::PushTokenError`] has two: a request that
/// could not be built will not be built next time either, while a refusal or
/// a transport failure is worth sending again on the next session.
#[derive(Debug, thiserror::Error)]
pub enum RenameError {
    /// Nothing was sent: the origin, the device id or the name cannot form a
    /// request.
    #[error("device rename request could not be built: {0}")]
    Request(String),
    /// The relay was asked and did not rename the device.
    #[error("device rename failed: {0}")]
    Relay(String),
}

/// Set the relay's label for the device `relay_device_id` names to
/// `nickname`, signed as that device.
///
/// `base_url`, `bearer`, `now_ms` and `sign` are what
/// [`crate::register_push_token`] takes, for the same reasons.
///
/// Idempotent at the relay: sending the name it already holds is a success,
/// so a caller sends it whenever it is unsure the relay heard rather than
/// tracking whether it did.
///
/// # Errors
/// [`RenameError::Request`] for an empty device id, a blank name, or an
/// origin that is not one; [`RenameError::Relay`] with what the generated
/// client reported otherwise, a name over the relay's bound included.
pub async fn rename_device(
    base_url: &str,
    bearer: &str,
    relay_device_id: &str,
    nickname: &str,
    now_ms: u64,
    sign: impl FnOnce(&[u8]) -> [u8; 64],
) -> Result<(), RenameError> {
    let device = relay_device_id.trim();
    if device.is_empty() {
        // An empty `X-Sunrise-Device` names no row, and the relay answers that
        // as a bad bearer, which would make this undiagnosable here.
        return Err(RenameError::Request(
            "no relay device id: register this device first".to_owned(),
        ));
    }
    if nickname.trim().is_empty() {
        return Err(RenameError::Request("empty device name".to_owned()));
    }

    let body = api::types::DeviceRenameRequest {
        nickname: nickname.to_owned(),
    };
    let date = sunrise_http_sig::date_header(now_ms);
    let signature = sunrise_http_sig::sign_with(sign, "PUT", RENAME_PATH, &date, Some(&body))
        .map_err(|e| RenameError::Request(e.to_string()))?;

    crate::client(base_url, bearer)
        .map_err(RenameError::Request)?
        .rename_device(
            RenameDeviceParams::default()
                .x_sunrise_device(device.to_owned())
                .x_sunrise_device_sig(signature)
                .date(date),
            &body,
        )
        .await
        .map_err(|e| RenameError::Relay(e.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{rename_device, RenameError};

    /// Refused before anything is signed or sent: an empty id would put an
    /// `X-Sunrise-Device` on the wire naming no row.
    #[tokio::test]
    async fn an_empty_device_id_is_refused_before_the_request() {
        let refused = rename_device("http://127.0.0.1:1", "bearer", "  ", "Desk", 0, |_| {
            panic!("nothing is signed for a request that cannot be sent")
        })
        .await;
        assert!(
            matches!(refused, Err(RenameError::Request(_))),
            "{refused:?}"
        );
    }

    /// A blank name is one the relay refuses too; asking would only spend a
    /// round trip on it.
    #[tokio::test]
    async fn a_blank_name_is_refused_before_the_request() {
        let refused = rename_device(
            "http://127.0.0.1:1",
            "bearer",
            "01HZY3W9ZQ6YB2Z5VB9V3K9F5C",
            "   ",
            0,
            |_| panic!("nothing is signed for a request that cannot be sent"),
        )
        .await;
        assert!(
            matches!(refused, Err(RenameError::Request(_))),
            "{refused:?}"
        );
    }
}
