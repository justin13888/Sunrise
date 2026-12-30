//! This device and its account on the relay: the device's identity, whether it
//! holds the account's identity key, the recovery blob, and registration.

use std::sync::Arc;

use zeroize::Zeroize as _;

#[cfg(doc)]
use crate::SunriseLogin;
use crate::{dto, BindingError, SunriseCore};

#[uniffi::export(async_runtime = "tokio")]
impl SunriseCore {
    /// This device's stable id, hex-encoded — what [`SunriseLogin::begin`]
    /// binds the token to.
    #[must_use]
    pub fn device_id(&self) -> String {
        sunrise_client_core::ids::hex_id(&self.inner.device_id())
    }

    /// This device's certificate (canonical CBOR), for pairing.
    #[must_use]
    pub fn device_cert(&self) -> Vec<u8> {
        self.inner.device_cert()
    }

    /// Whether this vault holds `ID_D_priv` — the account identity's
    /// unwrapping key.
    ///
    /// True on the device that created the account and on one restored from a
    /// recovery code; false on every device admitted by pairing, which since
    /// `#76` is handed only `ID_D_pub`.
    ///
    /// **This is the signal a client is meant to surface rather than act on,
    /// and it had reached none.** Where no recovery blob has been sealed, a
    /// `true` here means *this vault is the only place `ID_D_priv` exists, and
    /// losing it destroys the key permanently*: every `Recipient::Identity`
    /// copy in the op log becomes unopenable forever, and no recovery feature
    /// shipped afterwards can retrieve it, because sealing a blob needs the key
    /// it would carry. `docs/03-crypto/key-rotation.md` §Revocation has said so
    /// for some time; [#144](https://github.com/justin13888/Sunrise/issues/144)
    /// is that it was said nowhere a user could see.
    ///
    /// It is also the precondition on [`Self::bootstrap_account`] producing a
    /// recovery code at all: a paired device cannot seal a blob, and one that
    /// tried would hand its user a code decrypting to a key that opens nothing.
    #[must_use]
    pub fn holds_identity_key(&self) -> bool {
        self.inner.holds_identity_key()
    }

    /// This device's name, as its own cert carries it and every device list
    /// on the account shows it — the name to register with the relay, so the
    /// relay's label and the account's agree.
    #[must_use]
    pub fn device_nickname(&self) -> String {
        self.inner.device_nickname()
    }

    /// Whether this device can rename itself: whether it holds the account
    /// identity's signing key, which its cert must be signed with. False on a
    /// device admitted by pairing, whose cert only its sponsor could issue —
    /// the same answer as [`Self::can_sponsor_pairing`], asked for another
    /// reason.
    #[must_use]
    pub fn can_rename_device(&self) -> bool {
        self.inner.can_sponsor_pairing()
    }

    /// Rename this device to `nickname`, trimmed: `Command::RenameDevice`.
    ///
    /// Re-issues this device's cert under the new name and publishes it, so
    /// every replica's device list shows it after the next sync.
    ///
    /// Where [`Self::start_sync`] has named a relay and a relay device id,
    /// the relay's label is then set to the new name in the background
    /// ([`Self::rename_relay_device`]). The vault rename does not wait on it
    /// and does not fail with it: a relay that was not reached hears the name
    /// on the next session start, which sends it again.
    ///
    /// # Errors
    ///
    /// [`BindingError::Core`] for an empty name or one over 64 bytes, on a
    /// device where [`Self::can_rename_device`] is false, and on one this
    /// vault calls revoked; nothing is written for any of them.
    pub async fn rename_device(&self, nickname: String) -> Result<(), BindingError> {
        self.inner
            .submit(sunrise_core::Command::RenameDevice { nickname })
            .await?;
        self.announce_nickname();
        Ok(())
    }

    /// Set the relay's label for this device to the name its cert carries,
    /// signed as `relay_device_id`, and wait for the answer.
    ///
    /// `relay_device_id` is the id [`Self::register_relay_device`] or
    /// [`Self::bootstrap_account`] returned. [`Self::rename_device`] and
    /// [`Self::start_sync`] already send this without being asked; this is
    /// for a caller that wants to know whether the relay heard. Idempotent at
    /// the relay, and it takes its turn behind any background send still in
    /// flight, so it cannot be overtaken by an older name.
    ///
    /// # Errors
    ///
    /// [`BindingError::Relay`] with what the relay or the request builder
    /// said.
    pub async fn rename_relay_device(
        &self,
        relay_url: String,
        bearer: String,
        relay_device_id: String,
    ) -> Result<(), BindingError> {
        let _turn = self.relay_send.lock().await;
        tell_relay(
            Arc::clone(&self.inner),
            RelayTarget {
                url: relay_url,
                relay_device_id,
            },
            bearer,
        )
        .await
        .map_err(|e| BindingError::Relay(e.to_string()))
    }

    /// Whether a revocation of `device` is still owed to the relay.
    ///
    /// The other half of what a client must say after `RevokeDevice`, and the
    /// half a user actually asked for. The vault half is committed the moment
    /// the command returns; the relay half is a durable intent that needs a
    /// session, so a client that reported only the first would let someone with
    /// no network believe a stolen laptop had been cut off from the server
    /// ([#160](https://github.com/justin13888/Sunrise/issues/160)).
    ///
    /// `sunrise device revoke` has printed both since #160. This is what lets
    /// the Apple device list do the same rather than reintroducing the
    /// disclosure failure on a second client.
    ///
    /// # Errors
    /// [`BindingError::BadId`] when `device` is not a `dev_` reference, and
    /// [`BindingError::Core`] on a storage failure.
    pub fn relay_revocation_pending(
        &self,
        device: sunrise_id::EntityRef,
    ) -> Result<bool, BindingError> {
        if device.kind() != sunrise_id::EntityKind::Device {
            return Err(BindingError::BadId {
                id: device.to_str(),
                cause: "expected a device reference".into(),
            });
        }
        Ok(self.inner.relay_revocation_pending(device.bytes())?)
    }

    /// Where the relay's half of withdrawing `device`'s revocation stands
    /// (ADR-0056 §5).
    ///
    /// The other half of what a client must say after `WithdrawRevocation`,
    /// as [`Self::relay_revocation_pending`] is after `RevokeDevice`: the
    /// vault half is committed when the command returns, while a relay that
    /// was already told keeps refusing the device until a session sends the
    /// reinstatement. `Refused` is the relay's last answer that this device
    /// is not the one it recorded as the revoker; the device cannot sync
    /// through that relay, and pairing it again is the remedy. Each session
    /// asks again, so it turns `Clear` where the recorded revoker reinstates
    /// the device itself.
    ///
    /// # Errors
    /// [`BindingError::BadId`] when `device` is not a `dev_` reference, and
    /// [`BindingError::Core`] on a storage failure.
    pub fn relay_reinstatement_pending(
        &self,
        device: sunrise_id::EntityRef,
    ) -> Result<dto::RelayReinstatementKind, BindingError> {
        if device.kind() != sunrise_id::EntityKind::Device {
            return Err(BindingError::BadId {
                id: device.to_str(),
                cause: "expected a device reference".into(),
            });
        }
        Ok(self
            .inner
            .relay_reinstatement_pending(device.bytes())?
            .into())
    }

    /// Seal this account's identity keys into a recovery blob under a
    /// caller-supplied 32-byte seed.
    ///
    /// **Prefer [`Self::bootstrap_account`].** This is the raw operation, and
    /// the raw operation puts two things on the caller that the caller should
    /// not be carrying: drawing 32 bytes from a CSPRNG, and destroying them
    /// afterwards. A seed that crosses this seam lives in a Swift `Data` for as
    /// long as ARC decides, and a recovery code is the one secret whose whole
    /// value is that it exists in exactly two places — on the user's paper and
    /// inside the blob. `bootstrap_account` draws the seed on this side of the
    /// seam, uses it twice, and drops it.
    ///
    /// It is exposed because a caller that has a seed from somewhere else — a
    /// test vector, or a future social-recovery split that reassembles one from
    /// shares — has no other way in.
    ///
    /// # Errors
    ///
    /// [`BindingError::BadFixedBytes`] if `seed` is not exactly 32 bytes, and
    /// [`BindingError::Core`] on a device admitted by pairing, which holds no
    /// `ID_D_priv` to seal.
    pub fn seal_recovery_blob(&self, seed: Vec<u8>) -> Result<Vec<u8>, BindingError> {
        let mut seed: [u8; 32] = seed.try_into().map_err(|_| BindingError::BadFixedBytes {
            field: "recovery seed".to_owned(),
            expected: 32,
        })?;
        let out = self.inner.seal_recovery_blob(&seed);
        seed.zeroize();
        Ok(out?)
    }

    /// Publish this vault to the relay and come back with the recovery code —
    /// the whole of what `sunrise bootstrap` does, for the Apple clients.
    ///
    /// Before this existed, `apps/apple` could reach neither
    /// `Core::seal_recovery_blob` nor `POST /api/v1/accounts`, so **a vault
    /// created by the app had no recovery blob at all** and was therefore the
    /// only place `ID_D_priv` existed
    /// ([#181](https://github.com/justin13888/Sunrise/issues/181)).
    ///
    /// One call rather than three, and deliberately: the seed is drawn here,
    /// sealed here, uploaded here, and dropped here, so the code handed back is
    /// always the code the stored blob opens. `POST /accounts` answers `409
    /// RECOVERY_BLOB_EXISTS` to a second, differing blob rather than discarding
    /// it, which is what makes that guarantee hold across a retry — but only if
    /// the code is not shown until the upload has been accepted, and a caller
    /// holding three separate calls is a caller that can get that order wrong.
    ///
    /// [`dto::AccountBootstrap::recovery_code`] is `None` on a device admitted by
    /// pairing, which holds no `ID_D_priv`. That is not an error and the app
    /// must not present it as one: the device that created the account is the
    /// one that can produce a code, and this device's account already has one.
    /// A paired device that only needs its relay device id should call
    /// [`Self::register_relay_device`] instead, which publishes nothing about
    /// the account and asserts no terms.
    ///
    /// `terms_accepted_at_ms` is the `terms_at_ms` the relay records, and it is
    /// the **caller's** to supply because it is a product fact, not a clock
    /// reading: the moment this account's holder accepted the relay operator's
    /// terms. `docs/06-server/api.md` §Terms acceptance defines it. This method
    /// used to fill it with its own `now_ms()`, which decided on every caller's
    /// behalf that an acceptance had happened
    /// ([#183](https://github.com/justin13888/Sunrise/issues/183)). The relay
    /// keeps the first value it is sent, so a retry does not move it.
    ///
    /// The relay device id comes back in [`dto::AccountBootstrap::device_id`],
    /// and the caller must record it: the relay never sends it again, and it is
    /// what [`Self::start_sync`]'s `relay_device_id` names.
    ///
    /// # Errors
    ///
    /// [`BindingError::Core`] if the blob cannot be sealed, and
    /// [`BindingError::Relay`] with what the relay said.
    pub async fn bootstrap_account(
        &self,
        relay_url: String,
        bearer: String,
        email: String,
        nickname: String,
        terms_accepted_at_ms: u64,
    ) -> Result<dto::AccountBootstrap, BindingError> {
        // Exactly `sunrise bootstrap`'s sequence — draw, seal, encode, upload —
        // because it is the same function.
        let done = sunrise_client_core::account::bootstrap_account(
            &self.inner,
            &sunrise_core::SystemRng,
            &relay_url,
            &bearer,
            email,
            terms_accepted_at_ms,
            device_label(nickname),
        )
        .await
        .map_err(|e| match e {
            sunrise_client_core::account::AccountError::Seal(e) => BindingError::from(e),
            sunrise_client_core::account::AccountError::Relay(e) => {
                BindingError::Relay(e.to_string())
            }
        })?;

        Ok(dto::AccountBootstrap {
            identity_id: done.outcome.identity_id,
            email: done.outcome.email,
            device_id: done.outcome.device_id,
            // Read out only after the relay accepted the blob, so a code this
            // ever returns is a code the stored blob opens.
            recovery_code: done.recovery_code.map(|c| c.reveal().to_owned()),
        })
    }

    /// Whether this device has heard what the others did and sent what it wrote, waiting
    /// `budget_ms` for it at the most.
    ///
    /// A client asks before a removal. Two devices that replace the account identity
    /// without hearing of each other leave the person a choice to make (ADR-0089), so a
    /// removal is better done online, and the client says so where this is `false`.
    pub async fn caught_up_within(&self, budget_ms: u64) -> bool {
        let waited =
            sunrise_client_core::sync::wait_until_caught_up(&self.inner, budget_ms, &mut |_| {})
                .await;
        matches!(waited, Ok(Ok(())))
    }

    /// Make a new recovery code, put its blob on the relay in place of the old one, and
    /// return the words, as `sunrise identity new-code` does.
    ///
    /// What a client leads to after a removal that retired the code
    /// ([`dto::CommandOutcome::recovery_code_retired`]). It first waits until the sync
    /// session has sent what this vault wrote, so that the code is of an identity the
    /// other devices can hear of, and uses that session's credential. `relay_device_id` is the id
    /// [`Self::register_relay_device`] or [`Self::bootstrap_account`] returned.
    ///
    /// `None` on a device admitted by pairing, which has no key to make a code from.
    ///
    /// # Errors
    /// [`BindingError::Relay`] where the relay was not reached or did not take the blob.
    /// The code that was in place is then unchanged.
    pub async fn reissue_recovery_code(
        &self,
        relay_url: String,
        relay_device_id: String,
    ) -> Result<Option<String>, BindingError> {
        use sunrise_client_core::account::ReissueError;
        let relay = |e: &dyn std::fmt::Display| BindingError::Relay(e.to_string());
        if !self.inner.holds_identity_key() {
            return Ok(None);
        }
        sunrise_client_core::sync::wait_until_caught_up(&self.inner, REISSUE_SYNC_MS, &mut |_| {})
            .await
            .map_err(|e| relay(&e))?
            .map_err(|_| relay(&"this device has not synced its last changes yet"))?;
        let signer = self.inner.device_signer(relay_device_id.trim());
        let factory = crate::sse_factory(
            relay_url.trim(),
            Some(signer),
            crate::background::SyncLink::new(),
        );
        let mut transport = factory(self.inner.sync_credential().read())
            .await
            .map_err(|e| relay(&e))?;
        sunrise_client_core::account::reissue_recovery_code(
            &self.inner,
            &sunrise_core::SystemRng,
            transport.as_mut(),
        )
        .await
        .map(|code| Some(code.reveal().to_owned()))
        .map_err(|e| match e {
            ReissueError::Seal(e) => e.into(),
            e => relay(&e),
        })
    }

    /// Register this device on an account that already exists, and return the
    /// id the relay minted for it.
    ///
    /// The second half of [`Self::bootstrap_account`] on its own — exactly what
    /// `sunrise recover` does with `sunrise_relay_client::register_device`, and
    /// for the same reason. A device admitted by pairing joins an account its
    /// sponsor already published: it holds no `ID_D_priv` to seal, has no
    /// identity keys to add that the relay does not already hold, and has no
    /// business asserting a terms acceptance on the account holder's behalf.
    /// Before this existed such a device could reach the relay only through
    /// `bootstrap_account`, which the Apple app never called for it, so it held
    /// no relay device id and a relay with `require_device_sig` refused it
    /// ([#183](https://github.com/justin13888/Sunrise/issues/183)).
    ///
    /// Also the path a founding device takes when its id was never recorded:
    /// the relay treats a second registration of the same key as a second row
    /// rather than an error, so this cannot fail for having run before. The
    /// exception is a revoked device: the relay refuses a key or vault device
    /// id that a revoked row of the account carries, with `403
    /// DEVICE_REVOKED_REGISTER`
    /// ([#1300](https://github.com/justin13888/Sunrise/issues/1300)).
    ///
    /// The returned id is the caller's to record, for the reason
    /// [`dto::AccountBootstrap::device_id`] gives.
    ///
    /// # Errors
    ///
    /// [`BindingError::Relay`] with what the relay said.
    pub async fn register_relay_device(
        &self,
        relay_url: String,
        bearer: String,
        nickname: String,
    ) -> Result<String, BindingError> {
        sunrise_client_core::account::register_relay_device(
            &self.inner,
            &relay_url,
            &bearer,
            device_label(nickname),
        )
        .await
        .map_err(|e| BindingError::Relay(e.to_string()))
    }
}

/// How this build describes itself to `POST /api/v1/devices`: the caller's
/// nickname, this build's platform tag and version.
pub(crate) fn device_label(nickname: String) -> sunrise_client_core::account::DeviceLabel {
    sunrise_client_core::account::DeviceLabel {
        nickname,
        platform: platform_tag(),
        app_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
    }
}

/// The relay this device last started a sync session against, and the id it
/// answers to there: what a rename is told to.
#[derive(Debug, Clone)]
pub(crate) struct RelayTarget {
    pub(crate) url: String,
    pub(crate) relay_device_id: String,
}

/// How long [`SunriseCore::reissue_recovery_code`] waits for the session to send what the
/// vault wrote.
const REISSUE_SYNC_MS: u64 = 30_000;

/// How long a background rename may take before it is abandoned. The next
/// session start sends the name again, so giving up costs only latency.
const ANNOUNCE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

impl SunriseCore {
    /// Send this device's name to the relay [`Self::start_sync`] last named,
    /// in the background, when it named one and a bearer is held.
    ///
    /// Fire and forget, and bounded: the result is not reported, because the
    /// next session start sends the name again, and that resend is what
    /// carries a rename made offline to the relay.
    ///
    /// Ordered: each send waits for the one before it to answer or time out
    /// (`relay_send`), and reads the name only once it holds that turn. Every
    /// send is spawned after the rename it follows was committed, so the last
    /// one to run reads the latest name, and two quick renames cannot leave
    /// the relay holding the older one.
    pub(crate) fn announce_nickname(&self) {
        let target = self.relay_target.lock().map_or(None, |guard| guard.clone());
        let (Some(target), Some(bearer)) = (target, self.inner.sync_credential().get()) else {
            return;
        };
        let core = Arc::clone(&self.inner);
        let send = Arc::clone(&self.relay_send);
        self.rt.spawn(async move {
            let _turn = send.lock().await;
            let _ = tokio::time::timeout(ANNOUNCE_TIMEOUT, tell_relay(core, target, bearer)).await;
        });
    }
}

/// `PUT /api/v1/devices/me/nickname` with the name `core`'s cert carries,
/// signed by its device key.
async fn tell_relay(
    core: Arc<sunrise_core::Core>,
    target: RelayTarget,
    bearer: String,
) -> Result<(), sunrise_relay_client::RenameError> {
    let nickname = core.device_nickname();
    let now_ms = core.now_ms();
    sunrise_relay_client::rename_device(
        target.url.trim(),
        &bearer,
        &target.relay_device_id,
        &nickname,
        now_ms,
        move |message| core.sign_with_device_key(message),
    )
    .await
}

/// This build's platform tag, as `POST /api/v1/devices` names them. One
/// source for every registration path, so a founding, a paired and a
/// recovered device cannot describe their platform differently.
fn platform_tag() -> String {
    if cfg!(target_os = "ios") {
        "ios".to_owned()
    } else {
        "macos".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use crate::SunriseCore;

    /// A founding vault opened through the seam carries the client's name,
    /// and a rename through it re-issues the cert under the new one (#1383).
    #[tokio::test]
    async fn the_seam_names_and_renames_this_device() {
        let dir = tempfile::tempdir().unwrap();
        let core = SunriseCore::open_named(
            dir.path().to_string_lossy().into_owned(),
            vec![42u8; 32],
            "test".into(),
            None,
            Some("Studio Mac".into()),
        )
        .await
        .unwrap();
        assert_eq!(core.device_nickname(), "Studio Mac");
        assert!(
            core.can_rename_device(),
            "the founding device signs its own cert"
        );

        core.rename_device("Desk Mac".into()).await.unwrap();
        assert_eq!(core.device_nickname(), "Desk Mac");
        assert!(core.rename_device("  ".into()).await.is_err());
        assert_eq!(core.device_nickname(), "Desk Mac");
    }
}
