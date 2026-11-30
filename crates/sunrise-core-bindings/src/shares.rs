//! A Stream another account shared with this one, from the recipient's side:
//! opening a `sunrise://share/<token>` link, accepting it through its relay
//! viewer grant, listing what is held, and declining it
//! (`docs/03-crypto/sharing-with-others.md` §Granting access, steps 5 and 6).
//!
//! The same steps, in the same order, as the CLI's `sunrise accept` and
//! `sunrise share decline`, so an Apple sheet and a terminal accept a link
//! alike:
//!
//! 1. **Open** the grant ([`SunriseCore::open_share_link`]): it must name
//!    this account's identity, verify under the link's `granter_id_s_pub`
//!    over this account's `ID_D_pub`, and not have expired. Nothing reaches
//!    the relay before this, so a link made for someone else claims nothing.
//! 2. **Claim** the relay viewer grant under the link's claim token, then
//!    check the grant the relay bound is for the link's Stream. Where it is
//!    not, the claim is withdrawn again and the link refused
//!    ([`ShareRefusal::Mismatch`]).
//! 3. **Hold** the Stream key beside the relay grant's id
//!    (`Core::accept_share`), opened again rather than trusting step 1.
//!
//! A refusal the person can do something about is a value,
//! [`ShareRefusal`], so a client words each one; what is not (a closed
//! vault, a relay that cannot be reached) is a [`BindingError`].
//!
//! The claim token is a credential: it crosses this seam only inside the
//! token the link carries, and never reaches an error's text.

use std::future::Future;
use std::sync::Arc;

use sunrise_client_core::links::ShareLink;
use sunrise_client_core::relay_url::parse_relay_url;
use sunrise_core::{AcceptedStream, Core, CoreError, KeychainError, ReceivedShare};
use sunrise_crypto::ShareGrantError;
use sunrise_id::{EntityKind, EntityRef};
use sunrise_relay_client::grants::{self, GrantCaller, GrantError, ViewerGrant};

use crate::dto::hex16;
use crate::{BindingError, SunriseCore};

/// What a share link offers, once opened for this account.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShareOffer {
    /// The owner's Stream, as a Stream ref. Not a Stream of this account's.
    pub stream: EntityRef,
    /// The identity that signed the grant, as 32 lowercase hex digits: what
    /// the person compares with the owner's out of band.
    pub granter_identity_id: String,
    /// The Stream's name, as the owner sealed it.
    pub name: String,
    /// The Stream's color, in its wire spelling.
    pub color: String,
    /// When the share ends, ms since the epoch; `None` for never.
    pub expires_at_ms: Option<u64>,
}

impl From<ReceivedShare> for ShareOffer {
    fn from(s: ReceivedShare) -> Self {
        Self {
            stream: EntityRef::new(EntityKind::Stream, s.stream_id),
            granter_identity_id: hex16(&s.granter_identity_id),
            name: s.name,
            color: s.color,
            expires_at_ms: s.expires_at_ms,
        }
    }
}

/// Why a share link was not opened or accepted, one arm per thing the person
/// is told.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShareRefusal {
    /// The token is not a share link's.
    NotALink,
    /// This device holds no `ID_D_priv`: only the device that created the
    /// account can open a share (every paired one cannot).
    NoIdentityKey,
    /// The link was made for another account.
    OtherRecipient,
    /// The grant was not signed by the key the link names: a forgery or a
    /// damaged link.
    BadSignature,
    /// The share ended before it was opened.
    Expired,
    /// The grant does not open for another reason, in the core's words.
    Unopenable {
        /// What the core said.
        detail: String,
    },
    /// The relay holds no grant under the link for this account: withdrawn,
    /// expired, accepted first by another account, or this account's own.
    NotHeld,
    /// The relay's grant is for another Stream than the link's; it was
    /// withdrawn again, so nothing is accepted.
    Mismatch,
    /// As [`Self::Mismatch`], but the withdrawal failed, so this account
    /// still holds the relay grant.
    MismatchHeld {
        /// The relay's id for the grant, in hex.
        grant: String,
        /// What the relay said.
        detail: String,
    },
    /// The relay grant is claimed, but the key could not be kept on this
    /// device; accepting the same link again finishes it.
    HoldFailed {
        /// The relay's id for the grant, in hex.
        grant: String,
        /// What went wrong.
        detail: String,
    },
}

/// What [`SunriseCore::open_share_link`] made of a link.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShareOpening {
    /// It opens for this account.
    Offered {
        /// What it offers.
        offer: ShareOffer,
    },
    /// It does not.
    Refused {
        /// Why.
        refusal: ShareRefusal,
    },
}

/// What [`SunriseCore::accept_share_link`] did.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShareAcceptance {
    /// The relay grant names this account and the Stream key is held.
    Accepted {
        /// The share, as opened again when the key was held.
        offer: ShareOffer,
        /// The relay's id for the grant, in hex.
        relay_grant: String,
    },
    /// Nothing is accepted, or, for [`ShareRefusal::MismatchHeld`] and
    /// [`ShareRefusal::HoldFailed`], the claim stands and the key is not held.
    Refused {
        /// Why.
        refusal: ShareRefusal,
    },
}

/// A Stream another account shared with this one and this account still
/// holds. See [`sunrise_core::AcceptedStream`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SharedStream {
    /// The owner's Stream, as a Stream ref.
    pub stream: EntityRef,
    /// The identity it was accepted from, in hex.
    pub granter_identity_id: String,
    /// The Stream's name, as the owner sealed it at the newest epoch held.
    pub name: String,
    /// The Stream's color, in its wire spelling.
    pub color: String,
    /// When the share ends; `None` for never.
    pub expires_at_ms: Option<u64>,
    /// Whether this device can read it: a share accepted before the
    /// granter's key was kept reads once its link is accepted again.
    pub readable: bool,
    /// When the relay ended reading through the share's grant, if it did.
    pub grant_revoked_at_ms: Option<u64>,
    /// Ops logged in the share's replica.
    pub ops_applied: u64,
    /// Envelopes waiting on a writer's certificate or a key.
    pub waiting: u32,
}

impl From<AcceptedStream> for SharedStream {
    fn from(s: AcceptedStream) -> Self {
        Self {
            stream: EntityRef::new(EntityKind::Stream, s.stream_id),
            granter_identity_id: hex16(&s.granter_identity_id),
            name: s.name,
            color: s.color,
            expires_at_ms: s.expires_at_ms,
            readable: s.readable,
            grant_revoked_at_ms: s.grant_revoked_at_ms,
            ops_applied: s.ops_applied,
            waiting: s.waiting,
        }
    }
}

/// Who calls the relay, read once and checked before anything is sent.
struct Relay {
    origin: String,
    bearer: String,
    device: String,
}

impl Relay {
    fn new(relay_url: &str, bearer: String, device: String) -> Result<Self, BindingError> {
        let origin = parse_relay_url(relay_url)
            .map_err(|issue| BindingError::Relay(issue.to_string()))?
            .into_string();
        Ok(Self {
            origin,
            bearer,
            device,
        })
    }

    fn caller(&self) -> GrantCaller<'_> {
        GrantCaller {
            base_url: &self.origin,
            bearer: &self.bearer,
            relay_device_id: &self.device,
        }
    }
}

/// The refusal a failed open is, or the failure it is where the person can
/// do nothing about it.
fn open_refusal(e: CoreError) -> Result<ShareRefusal, BindingError> {
    match e {
        CoreError::Keychain(KeychainError::IdentitySecretAbsent) => Ok(ShareRefusal::NoIdentityKey),
        CoreError::Keychain(KeychainError::ShareGrant(g)) => Ok(match g {
            ShareGrantError::OtherRecipient => ShareRefusal::OtherRecipient,
            ShareGrantError::BadSignature => ShareRefusal::BadSignature,
            ShareGrantError::Expired => ShareRefusal::Expired,
            other => ShareRefusal::Unopenable {
                detail: other.to_string(),
            },
        }),
        other => Err(other.into()),
    }
}

/// Whether a relay's answer to a withdrawal leaves the grant gone: it let it
/// go, or it no longer holds it for this account, which it answers alike.
fn withdrawal_settled(outcome: &Result<(), GrantError>) -> bool {
    matches!(outcome, Ok(()) | Err(GrantError::NotHeld))
}

/// Steps 1 to 3 of the module docs, with the relay's two calls handed in so
/// the order and every refusal are tested without one. `claim` is not
/// awaited until the grant has opened.
async fn accept_through<W, WF>(
    core: &Core,
    link: &ShareLink,
    claim: impl Future<Output = Result<ViewerGrant, GrantError>>,
    withdraw: W,
) -> Result<ShareAcceptance, BindingError>
where
    W: FnOnce([u8; 16]) -> WF,
    WF: Future<Output = Result<(), GrantError>>,
{
    let refused = |refusal| Ok(ShareAcceptance::Refused { refusal });
    let offer = match core.open_share_grant(link.granter_id_s_pub(), link.grant_bytes()) {
        Ok(offer) => offer,
        Err(e) => return refused(open_refusal(e)?),
    };
    let held = match claim.await {
        Ok(held) => held,
        Err(GrantError::NotHeld) => return refused(ShareRefusal::NotHeld),
        Err(e) => return Err(BindingError::Relay(e.to_string())),
    };
    let grant = hex16(&held.grant_id);
    if held.stream_id != offer.stream_id {
        // The claim already bound the grant to this account: let it go again,
        // and say so where the relay would not.
        let outcome = withdraw(held.grant_id).await;
        return refused(match outcome {
            Ok(()) | Err(GrantError::NotHeld) => ShareRefusal::Mismatch,
            Err(e) => ShareRefusal::MismatchHeld {
                grant,
                detail: e.to_string(),
            },
        });
    }
    match core.accept_share(link.granter_id_s_pub(), link.grant_bytes(), held.grant_id) {
        Ok(share) => Ok(ShareAcceptance::Accepted {
            offer: share.into(),
            relay_grant: grant,
        }),
        Err(e) => refused(ShareRefusal::HoldFailed {
            grant,
            detail: e.to_string(),
        }),
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl SunriseCore {
    /// Open the share a `sunrise://share/<token>` link carries, as this
    /// account's identity at this vault's clock. Writes nothing and sends
    /// nothing: what an accept sheet shows before the person decides.
    ///
    /// # Errors
    /// [`BindingError::Core`] for a closed vault; every refusal the person
    /// is told about is [`ShareOpening::Refused`].
    pub fn open_share_link(&self, token: String) -> Result<ShareOpening, BindingError> {
        let Some(link) = ShareLink::from_token(&token) else {
            return Ok(ShareOpening::Refused {
                refusal: ShareRefusal::NotALink,
            });
        };
        Ok(
            match self
                .inner
                .open_share_grant(link.granter_id_s_pub(), link.grant_bytes())
            {
                Ok(share) => ShareOpening::Offered {
                    offer: share.into(),
                },
                Err(e) => ShareOpening::Refused {
                    refusal: open_refusal(e)?,
                },
            },
        )
    }

    /// Accept the share `token` carries: open it, claim its relay viewer
    /// grant at `relay_url` as `relay_device_id` with `bearer`, check the
    /// grant is for the link's Stream, and hold the Stream key beside the
    /// grant's id. See the module docs for the order and why it holds.
    ///
    /// Safe to repeat: a second accept of the same link claims the same
    /// grant, which the relay answers again, and replaces what was held.
    ///
    /// # Errors
    /// [`BindingError::Relay`] for a relay URL that is not an origin, or a
    /// claim the relay refused for any reason but [`ShareRefusal::NotHeld`]'s
    /// or could not be reached for; [`BindingError::Core`] for a closed vault.
    pub async fn accept_share_link(
        &self,
        token: String,
        relay_url: String,
        bearer: String,
        relay_device_id: String,
    ) -> Result<ShareAcceptance, BindingError> {
        let Some(link) = ShareLink::from_token(&token) else {
            return Ok(ShareAcceptance::Refused {
                refusal: ShareRefusal::NotALink,
            });
        };
        let relay = Relay::new(&relay_url, bearer, relay_device_id)?;
        let caller = relay.caller();
        let core = Arc::clone(&self.inner);
        let claim = grants::claim_viewer_grant(
            &caller,
            link.claim_token(),
            self.inner.now_ms(),
            move |m| core.sign_with_device_key(m),
        );
        let core = Arc::clone(&self.inner);
        let withdraw = |grant| {
            grants::withdraw_viewer_grant(&caller, grant, self.inner.now_ms(), move |m| {
                core.sign_with_device_key(m)
            })
        };
        accept_through(&self.inner, &link, claim, withdraw).await
    }

    /// Every Stream shared with this account that it still holds, ordered by
    /// granter and then Stream, with how far this device read each.
    ///
    /// # Errors
    /// [`BindingError::Core`] for a closed vault or a storage failure.
    pub fn shared_streams(&self) -> Result<Vec<SharedStream>, BindingError> {
        Ok(self
            .inner
            .accepted_streams()?
            .into_iter()
            .map(SharedStream::from)
            .collect())
    }

    /// Decline the owner's `stream` shared by `granter_identity_id` (hex):
    /// withdraw every relay viewer grant the held share records, then drop
    /// the key and what was read through it. Returns whether anything was
    /// held.
    ///
    /// The key is dropped only once the relay has let go of every grant, so
    /// a refusal leaves the share as it was, for a retry.
    ///
    /// # Errors
    /// [`BindingError::BadFixedBytes`] for an identity id that is not 32 hex
    /// digits; [`BindingError::Relay`] for a relay URL that is not an origin
    /// or a withdrawal the relay did not settle; [`BindingError::Core`] for a
    /// closed vault or a storage failure.
    pub async fn decline_shared_stream(
        &self,
        granter_identity_id: String,
        stream: EntityRef,
        relay_url: String,
        bearer: String,
        relay_device_id: String,
    ) -> Result<bool, BindingError> {
        let granter = crate::dto::from_hex::<16>(&granter_identity_id, "granter_identity_id")?;
        let Some(held) = self
            .inner
            .held_shares()?
            .into_iter()
            .find(|h| h.granter_identity_id == granter && h.stream_id == *stream.bytes())
        else {
            return Ok(false);
        };
        let relay = Relay::new(&relay_url, bearer, relay_device_id)?;
        let caller = relay.caller();
        let withdraw = |grant| {
            let core = Arc::clone(&self.inner);
            grants::withdraw_viewer_grant(&caller, grant, self.inner.now_ms(), move |m| {
                core.sign_with_device_key(m)
            })
        };
        decline_through(
            &self.inner,
            granter,
            *stream.bytes(),
            held.relay_grant_ids,
            withdraw,
        )
        .await
    }
}

/// The held-share half of [`SunriseCore::decline_shared_stream`], with the
/// relay's withdrawal handed in as [`accept_through`] takes it: withdraw
/// every grant in `relay_grants`, in order, and drop the key only once each
/// has settled. The first refusal returns before the drop, so the share
/// stays held for a retry.
async fn decline_through<W, WF>(
    core: &Core,
    granter: [u8; 16],
    stream_id: [u8; 16],
    relay_grants: Vec<[u8; 16]>,
    mut withdraw: W,
) -> Result<bool, BindingError>
where
    W: FnMut([u8; 16]) -> WF,
    WF: Future<Output = Result<(), GrantError>>,
{
    for grant in relay_grants {
        let outcome = withdraw(grant).await;
        if !withdrawal_settled(&outcome) {
            let why = outcome.err().map(|e| e.to_string()).unwrap_or_default();
            return Err(BindingError::Relay(why));
        }
    }
    Ok(core.drop_held_share(granter, stream_id)?)
}

#[cfg(test)]
mod tests;
