//! The one error shape this surface returns.
//!
//! kynos renders every failure as an [RFC 9457] problem document, including its
//! own extractor rejections — a body that will not parse, a header that will
//! not decode — and each appears in the operation's `responses` because
//! `FromRequestParts::Rejection` is required to describe itself. Declaring the
//! handler's own failures the same way is what keeps the description's
//! `responses` complete rather than "whatever the handler happened to build".
//!
//! `status` is read once and becomes the `statuses()` const, the short-circuit
//! const and the `Responses` keys, so those three cannot disagree.
//!
//! # Why the `code` survives the envelope change
//!
//! The envelope moved from `{"error":{"code","message"}}` to a problem
//! document, but [`codes`] is a *client* contract — `docs/06-server/api.md`
//! §errors says clients map these to translated strings — and a client cannot
//! map a `type` URI it has never seen. Each variant therefore carries its code
//! as an RFC 9457 **extension member**, published beside `type`, `title`,
//! `status` and `detail` rather than in place of them. The problem document is
//! the envelope; the code is still the discriminator.
//!
//! [RFC 9457]: https://www.rfc-editor.org/rfc/rfc9457

use kynos::error::rejection::AuthRejection;

/// Stable error codes.
///
/// A client contract: clients map these to translated strings, so they are
/// constants rather than strings formatted at the call site.
pub mod codes {
    /// Token signature, issuer, or audience did not validate. Also the code
    /// every device-binding failure *upstream of the device lookup* collapses
    /// to — see [`super::ApiError`] for where the line is drawn and why.
    pub const AUTH_TOKEN_INVALID: &str = "AUTH_TOKEN_INVALID";
    /// The caller's device resolved to an active row on the authenticated
    /// account and its `header_sig_v2` binding still did not check out.
    ///
    /// Mirrors [`sunrise_error::ErrorCode::AuthDeviceSigInvalid`] (registry id
    /// 204). Only [`super::ApiError::device_sig_invalid`] produces it, which
    /// is what keeps the two-tier rule a property rather than a convention.
    pub const AUTH_DEVICE_SIG_INVALID: &str = "AUTH_DEVICE_SIG_INVALID";
    /// First login for an unknown account while `allow_signup = false`.
    pub const AUTH_SIGNUP_DISABLED: &str = "AUTH_SIGNUP_DISABLED";
    /// Caller is not an active device of the account.
    pub const AUTH_DEVICE_NOT_OWNER: &str = "AUTH_DEVICE_NOT_OWNER";
    /// The named device is not on this account.
    pub const DEVICE_NOT_FOUND: &str = "DEVICE_NOT_FOUND";
    /// A reinstatement named a device the caller is not the recorded revoker
    /// of: another device revoked it, or the revocation recorded no device (an
    /// unsigned revoke, or one from before the relay recorded revokers).
    /// Not retryable; the device is readmitted only by pairing it again
    /// (ADR-0056 §5).
    pub const DEVICE_NOT_REVOKER: &str = "DEVICE_NOT_REVOKER";
    /// A reinstatement from the recorded revoker, signed under a `Date` no
    /// later than the revocation it would undo: a replay of a reinstatement
    /// captured before the device was revoked again, or a genuine one signed
    /// in the same second as its revoke. Retryable: signed again, a genuine
    /// one carries a later `Date` and succeeds (ADR-0056 §5).
    pub const DEVICE_REINSTATE_PREDATES_REVOKE: &str = "DEVICE_REINSTATE_PREDATES_REVOKE";
    /// A registration offered a `device_pub_s` or a `vault_device_id` that a
    /// revoked device of the same account carries. Not retryable: the device
    /// comes back only through its revoker's reinstatement (ADR-0056 §5), or
    /// by pairing again under new keys (#1300).
    pub const DEVICE_REVOKED_REGISTER: &str = "DEVICE_REVOKED_REGISTER";
    /// Malformed body or field.
    pub const VALIDATION_INVALID: &str = "VALIDATION_INVALID";
    /// A chunk's ciphertext BLAKE3 disagrees with the hash the client supplied.
    pub const BLOB_HASH_MISMATCH: &str = "BLOB_HASH_MISMATCH";
    /// `finalize` names a chunk that was never uploaded.
    pub const BLOB_CHUNK_MISSING: &str = "BLOB_CHUNK_MISSING";
    /// No committed blob under that id for this account.
    pub const BLOB_NOT_FOUND: &str = "BLOB_NOT_FOUND";
    /// `GET /sync/events` presented a `Last-Event-ID` on the first stream
    /// after a `Subscribe`, so the resume point and the cursors are two
    /// different statements of position and the server will not pick one.
    ///
    /// Mirrors [`sunrise_error::ErrorCode::SyncResumeConflict`] (registry id
    /// 513).
    pub const SYNC_RESUME_CONFLICT: &str = "SYNC_RESUME_CONFLICT";
    /// A chunk `PUT` named an upload that is not open: `init` never handed
    /// out its id, or it was finalized, discarded, or swept. The client drops
    /// the id and reserves a fresh one; re-sending under it cannot succeed.
    ///
    /// Mirrors [`sunrise_error::ErrorCode::SyncOpInvalid`], the code the
    /// client's upload drain switches on to forget a reserved upload id.
    pub const SYNC_OP_INVALID: &str = "SYNC_OP_INVALID";
    /// The relay could not read or write its storage: the durable op log, the
    /// metadata store behind it, the session store, or the blob backend
    /// (ADR-0062 §1). Retryable.
    pub const RELAY_STORAGE_UNAVAILABLE: &str = "RELAY_STORAGE_UNAVAILABLE";
    /// The bearer could not be verified because the OIDC issuer's discovery
    /// document or key set could not be fetched, and no usable cached key
    /// answers for it: the issuer is down, slow past the fetch deadline, or
    /// serving something that is not a key set. Retryable, and a statement
    /// about the relay's dependency rather than the caller's credential, so it
    /// is a `503` that charges nothing against the caller's failed-auth budget.
    pub const IDP_UNAVAILABLE: &str = "IDP_UNAVAILABLE";
    /// No live pairing session under that `pair_id` for this account: it was
    /// never opened, expired, was aborted, overflowed its per-role buffer, or
    /// belongs to another account. Not retryable; the pairing starts again
    /// from a new code.
    ///
    /// Mirrors [`sunrise_error::ErrorCode::RelayPairSessionGone`] (registry id
    /// 602).
    pub const RELAY_PAIR_SESSION_GONE: &str = "RELAY_PAIR_SESSION_GONE";
    /// The viewer grant a request named is not in force for the caller: it
    /// was withdrawn, has expired, is claimed by another account, or never
    /// existed, which the relay does not tell apart (ADR-0074). Also the code
    /// a sync stream reading through the grant closes with. Not retryable;
    /// the owner grants again.
    ///
    /// Mirrors [`sunrise_error::ErrorCode::RelayGrantRevoked`] (registry id
    /// 600).
    pub const RELAY_GRANT_REVOKED: &str = "RELAY_GRANT_REVOKED";
    /// `POST /accounts` offered a recovery blob for an account that already
    /// holds a different one. The column is write-once; re-sending the same
    /// bytes still succeeds.
    pub const RECOVERY_BLOB_EXISTS: &str = "RECOVERY_BLOB_EXISTS";
    /// The account has no recovery blob to serve.
    pub const RECOVERY_BLOB_NOT_FOUND: &str = "RECOVERY_BLOB_NOT_FOUND";
    /// `PUT /snapshots/{stream_id}?replaces=` named a pin that is not the one
    /// in place: another device pinned a record since this one read it. Nothing
    /// was written; the publisher reads the pin again (ADR-0068).
    pub const SNAPSHOT_SUPERSEDED: &str = "SNAPSHOT_SUPERSEDED";
    /// `PUT /accounts/me/key_bundle` named a pin that is not the one in place:
    /// another device pinned a key bundle since this one read it. Nothing was
    /// written; the publisher reads the pin again (ADR-0069).
    pub const KEY_BUNDLE_SUPERSEDED: &str = "KEY_BUNDLE_SUPERSEDED";
    /// `PUT /accounts/me/identity_chain` named a record that is not the one in
    /// place: another device pinned the account's identity chain since this
    /// one read it. Nothing was written; the publisher reads again (ADR-0070).
    pub const IDENTITY_CHAIN_SUPERSEDED: &str = "IDENTITY_CHAIN_SUPERSEDED";
    /// The account has no identity chain record pinned: it never rotated its
    /// identity, or no device has published the rotation yet.
    pub const IDENTITY_CHAIN_NOT_FOUND: &str = "IDENTITY_CHAIN_NOT_FOUND";
    /// The bearer is valid and the authentication behind it is not recent or
    /// strong enough for the operation. The client re-runs its OIDC
    /// authorization request with `max_age=0` (or `prompt=login`, or the
    /// operator's `acr_values`) and retries; refreshing the token does not
    /// help, because a refresh does not move `auth_time`.
    pub const AUTH_STEP_UP_REQUIRED: &str = "AUTH_STEP_UP_REQUIRED";
    /// `DELETE /accounts/me` presented a `confirm_phrase` that was consumed,
    /// expired, or never issued. The client re-runs
    /// `POST /accounts/me/delete/initiate`.
    pub const ACCOUNT_DELETE_PHRASE_INVALID: &str = "ACCOUNT_DELETE_PHRASE_INVALID";
    /// The account is pending deletion, so it may open no sync session,
    /// publish no op and start or finish no upload. Not retryable: nothing
    /// undoes a confirmed deletion.
    pub const ACCOUNT_PENDING_DELETION: &str = "ACCOUNT_PENDING_DELETION";
    /// The request was refused under the rate-limit policy
    /// (`docs/06-server/api.md` §Rate limits). Always a `429` with a
    /// `Retry-After` header, built only by
    /// [`crate::api::ratelimit::RateLimited`].
    ///
    /// Mirrors [`sunrise_error::ErrorCode::RateLimited`] (registry id 800).
    pub const RATE_LIMITED: &str = "RATE_LIMITED";

    /// Server-side failure.
    pub const FATAL_INTERNAL: &str = "FATAL_INTERNAL";
}

/// A failure this surface can return.
///
/// Every authentication and device-binding failure is a `401`
/// [`ApiError::Unauthenticated`], and the code it carries follows one rule:
///
/// - **Before the caller's device has resolved** — no credential, a bearer
///   that did not verify, an account that did not resolve, a device id that is
///   not an active row on this account — the code is
///   [`codes::AUTH_TOKEN_INVALID`]. Anything finer would answer "does this
///   device exist on this account?" for an unauthenticated caller, which is an
///   enumeration oracle, and the server distinguishes the cases in its own log
///   instead.
/// - **After it has resolved** — the caller is provably an active device of
///   the authenticated account, and only its *signature* is wrong or stale —
///   the code is [`codes::AUTH_DEVICE_SIG_INVALID`]. Nothing is disclosed that
///   the caller did not already prove, and the distinction is the difference
///   between "fix your clock and re-sign" and "get a new bearer", which a
///   client cannot guess and will otherwise get wrong by refreshing a token
///   that was never the problem.
///
/// The one further distinction a client needs — "your token expired, refresh
/// and retry" — travels as a `WWW-Authenticate` challenge, which is what RFC
/// 6750 defines for exactly that and which does not require a second code.
#[derive(Debug, thiserror::Error, kynos::ApiError)]
#[problem(base = "https://sunrise.app/problems/")]
pub enum ApiError {
    /// The request was structurally valid but semantically wrong.
    #[error("{message}")]
    #[problem(status = 400, title = "Invalid request")]
    Validation {
        /// The stable client-facing code.
        #[problem(extension)]
        code: &'static str,
        /// Safe-for-logs summary: never quotes a token, a key, or a subject.
        message: String,
    },

    /// No credential, a bad one, or a device binding that did not check out.
    #[error("authentication required")]
    #[problem(status = 401, title = "Unauthenticated")]
    Unauthenticated {
        /// [`codes::AUTH_TOKEN_INVALID`], or
        /// [`codes::AUTH_DEVICE_SIG_INVALID`] once the caller's device has
        /// resolved. See the type's own docs for where the line sits.
        #[problem(extension)]
        code: &'static str,
    },

    /// First login for an unknown account while `allow_signup = false`.
    ///
    /// Separate from [`ApiError::Forbidden`] because it is a statement about
    /// the *server's* policy rather than about the caller, and a client shows
    /// it as "this server is not accepting new accounts" rather than as a
    /// permission failure.
    #[error("sign-up is disabled on this server")]
    #[problem(status = 403, title = "Sign-up disabled")]
    SignupDisabled {
        /// Always [`codes::AUTH_SIGNUP_DISABLED`].
        #[problem(extension)]
        code: &'static str,
    },

    /// Authenticated, but not permitted to act on this resource.
    #[error("{message}")]
    #[problem(status = 403, title = "Forbidden")]
    Forbidden {
        /// The stable client-facing code.
        #[problem(extension)]
        code: &'static str,
        /// Safe-for-logs summary.
        message: String,
    },

    /// No such resource on this account.
    #[error("{message}")]
    #[problem(status = 404, title = "Not found")]
    NotFound {
        /// The stable client-facing code.
        #[problem(extension)]
        code: &'static str,
        /// Safe-for-logs summary.
        message: String,
    },

    /// The request is well-formed but the resource is not in a state that
    /// admits it — a `finalize` naming a chunk that never arrived.
    #[error("{message}")]
    #[problem(status = 409, title = "Conflict")]
    Conflict {
        /// The stable client-facing code.
        #[problem(extension)]
        code: &'static str,
        /// Safe-for-logs summary.
        message: String,
    },

    /// A dependency the request needs is temporarily unavailable.
    ///
    /// Distinct from [`ApiError::Internal`] because it is *retryable*: an op
    /// batch the relay could not durably store must stay in the client's
    /// outbox, and a 500 tells it the opposite.
    #[error("{message}")]
    #[problem(status = 503, title = "Temporarily unavailable")]
    Unavailable {
        /// The stable client-facing code.
        #[problem(extension)]
        code: &'static str,
        /// Safe-for-logs summary.
        message: String,
    },

    /// Storage failed. Never carries the underlying message: a SQLite error
    /// string can name columns and constraints, which is the shape of an
    /// internal detail a client should not receive.
    #[error("internal error")]
    #[problem(status = 500, title = "Internal error")]
    Internal {
        /// Always [`codes::FATAL_INTERNAL`].
        #[problem(extension)]
        code: &'static str,
    },
}

impl ApiError {
    /// `400 VALIDATION_INVALID`.
    #[must_use]
    pub fn validation(message: impl Into<String>) -> Self {
        Self::Validation {
            code: codes::VALIDATION_INVALID,
            message: message.into(),
        }
    }

    /// `400` with a caller-chosen code, for the blob failures that are
    /// separately actionable.
    #[must_use]
    pub fn validation_coded(code: &'static str, message: impl Into<String>) -> Self {
        Self::Validation {
            code,
            message: message.into(),
        }
    }

    /// `401 AUTH_TOKEN_INVALID` — every authentication failure that has not
    /// yet resolved the caller's device.
    #[must_use]
    pub fn unauthenticated() -> Self {
        Self::Unauthenticated {
            code: codes::AUTH_TOKEN_INVALID,
        }
    }

    /// `401 AUTH_DEVICE_SIG_INVALID` — the signature, and only the signature.
    ///
    /// `api/signed.rs::verify_bytes` is the one place this is emitted, in three
    /// spots. Two are after the caller's device has resolved to an active row
    /// on the authenticated account; one is not:
    ///
    /// 1. **Before any lookup** — `require_device_sig` is set and the caller
    ///    did not present a *complete* binding. `verify_bytes` destructures
    ///    `X-Sunrise-Device` and `X-Sunrise-Device-Sig` together, so this takes
    ///    a request missing either one as well as a request missing both. It
    ///    discloses nothing about the account: `GET /meta` already publishes
    ///    `device_binding_required` to anyone who asks. See the caveat below
    ///    for what it does disclose.
    /// 2. **After** the lookup — the `Date` header is absent.
    /// 3. **After** the lookup — `verify_canonical` refused: a bad signature,
    ///    an unparseable key, or a `Date` outside the ±300 s replay window.
    ///    This is the case the code exists for. A drifted clock is cured by
    ///    setting the clock, and a client told `AUTH_TOKEN_INVALID` instead
    ///    refreshes a bearer that was never the problem, forever.
    ///
    /// What must stay [`Self::unauthenticated`] is everything that would answer
    /// a question about the account: a device id that is not an active row
    /// here, a header that disagrees with the token's own `device_id` claim,
    /// and any failure to resolve the account or the bearer. A code that
    /// separated those would answer "which devices does this account have?" for
    /// a caller who has proved nothing.
    /// `an_unknown_device_is_still_indistinguishable_from_a_bad_bearer` is the
    /// guard on that half.
    ///
    /// # What case 1 discloses
    ///
    /// With `require_device_sig = true`, a caller who sends no binding gets
    /// `401 AUTH_DEVICE_SIG_INVALID` on a valid bearer and
    /// `401 AUTH_TOKEN_INVALID` on an invalid one — the bearer never reaches
    /// this code, so the two are told apart. Both were `AUTH_TOKEN_INVALID`
    /// before. That is a bearer-validity oracle, and it is live wherever
    /// `require_device_sig` is on, which `ServerConfig` derives from
    /// `oidc_issuer` when the operator does not set it.
    ///
    /// It is narrow: the endpoint returns no `200` to a binding-less caller
    /// whatever the bearer says, so it separates "this token is currently
    /// valid" from "it is not" and discloses nothing about the account behind
    /// it — against an attacker who already holds the token to test.
    ///
    /// **Accepted, not pending.** ADR-0035
    /// (`docs/11-adr/0035-bearer-validity-oracle-accepted.md`) keeps this case
    /// unconditionally and adds no configuration. The reason is *not* `GET
    /// /meta`'s `device_binding_required`, which answers a different question:
    /// it says the server demands a binding, not whether a given bearer is
    /// good. The reason is the **bootstrap exemption**. `POST /accounts` and
    /// `POST /devices` take [`super::signed::SignedBootstrap`], which accepts a
    /// bearer with no binding at all on every configuration — a device cannot
    /// sign before it exists — and `caller_of` resolves the bearer before the
    /// headers and the body, so an invalid one is a `401` while a valid one
    /// reaches the handler's validation (`400`) or succeeds (`201`). The same
    /// disclosure is therefore already open, unavoidable, and stronger two
    /// routes away, and putting case 1 behind a setting would quieten a weaker
    /// duplicate while telling an operator they were hidden.
    /// [`Self::signup_disabled`]'s `403` is a third instance, chosen on the
    /// identical reasoning. What stays hidden is everything about the
    /// *account*, which is the rule above.
    #[must_use]
    pub fn device_sig_invalid() -> Self {
        Self::Unauthenticated {
            code: codes::AUTH_DEVICE_SIG_INVALID,
        }
    }

    /// `403 AUTH_SIGNUP_DISABLED`.
    #[must_use]
    pub fn signup_disabled() -> Self {
        Self::SignupDisabled {
            code: codes::AUTH_SIGNUP_DISABLED,
        }
    }

    /// `403` with a stable code.
    #[must_use]
    pub fn forbidden(code: &'static str, message: impl Into<String>) -> Self {
        Self::Forbidden {
            code,
            message: message.into(),
        }
    }

    /// `404` with a stable code.
    #[must_use]
    pub fn not_found(code: &'static str, message: impl Into<String>) -> Self {
        Self::NotFound {
            code,
            message: message.into(),
        }
    }

    /// `409` with a stable code.
    #[must_use]
    pub fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::Conflict {
            code,
            message: message.into(),
        }
    }

    /// `503`, retryable, carrying the relay-storage code.
    #[must_use]
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::Unavailable {
            code: codes::RELAY_STORAGE_UNAVAILABLE,
            message: message.into(),
        }
    }

    /// `503 IDP_UNAVAILABLE`: the issuer's metadata could not be fetched, so
    /// the bearer could be neither accepted nor refused.
    ///
    /// Not a `401`. A `401` tells the client to refresh a credential that was
    /// never the problem, and the rate limiter charges every `401` against the
    /// caller's address, so an issuer outage would otherwise turn into a
    /// `429` lockout of every client that kept retrying.
    #[must_use]
    pub fn idp_unavailable() -> Self {
        Self::Unavailable {
            code: codes::IDP_UNAVAILABLE,
            message: "the OIDC issuer could not be reached to verify the bearer".to_owned(),
        }
    }

    /// `500 FATAL_INTERNAL`.
    #[must_use]
    pub fn internal() -> Self {
        Self::Internal {
            code: codes::FATAL_INTERNAL,
        }
    }
}

impl From<AuthRejection> for ApiError {
    /// Both of kynos's rejections land on the collapse.
    ///
    /// `AuthRejection` carries a status and an optional challenge and nothing
    /// application-shaped, so there is no finer distinction available here even
    /// if one were wanted — and the type's own docs say one is not.
    fn from(_: AuthRejection) -> Self {
        Self::unauthenticated()
    }
}

impl From<crate::store::MetadataError> for ApiError {
    /// The refusals keep the codes they always had; a backend that did not
    /// answer is `503 RELAY_STORAGE_UNAVAILABLE`, which the client retries
    /// (ADR-0062 §1). The cause is logged and never sent: a SQLite error
    /// string can name columns and constraints.
    fn from(e: crate::store::MetadataError) -> Self {
        use crate::store::MetadataError;
        match e {
            // A server-policy refusal, not a caller failure: 403 with its own
            // code, matching what the surface this replaces returned.
            MetadataError::SignupDisabled => Self::signup_disabled(),
            MetadataError::RecoveryBlobExists => Self::conflict(
                codes::RECOVERY_BLOB_EXISTS,
                "this account already holds a different recovery blob".to_owned(),
            ),
            MetadataError::NotFound => Self::not_found(
                codes::DEVICE_NOT_FOUND,
                "no such record on this account".to_owned(),
            ),
            MetadataError::DeviceRevoked => Self::forbidden(
                codes::DEVICE_REVOKED_REGISTER,
                "a revoked device of this account carries that key or vault device id; \
                 it comes back only when its revoker reinstates it, or by pairing again",
            ),
            MetadataError::Unavailable(_) => {
                storage_failed(&e);
                Self::unavailable("the relay's metadata store is unavailable")
            }
        }
    }
}

impl From<crate::blob::BlobError> for ApiError {
    /// A blob backend that did not answer is `503 RELAY_STORAGE_UNAVAILABLE`,
    /// like the metadata store's; a manifest that does not parse is the
    /// server's own fault and stays `500`; a chunk for an upload that is not
    /// open is `404 SYNC_OP_INVALID`, the refusal the client reads as "this
    /// upload id is spent" and answers with a fresh `init`.
    fn from(e: crate::blob::BlobError) -> Self {
        match e {
            crate::blob::BlobError::Unavailable(_) => {
                storage_failed(&e);
                Self::unavailable("the relay's blob store is unavailable")
            }
            crate::blob::BlobError::UploadNotOpen => Self::not_found(
                codes::SYNC_OP_INVALID,
                "no open upload under that id; reserve a new one with init",
            ),
            crate::blob::BlobError::Corrupt(_) => {
                tracing::error!(
                    ev = "srv.store.failed",
                    err_kind = "internal",
                    cause = %e,
                    "storage error"
                );
                Self::internal()
            }
        }
    }
}

/// `srv.store.failed`, once, wherever a storage failure becomes a response.
fn storage_failed(cause: &dyn std::fmt::Display) {
    tracing::error!(
        ev = "srv.store.failed",
        err_code = %sunrise_error::ErrorCode::RelayStorageUnavailable,
        err_kind = "transient",
        retryable = true,
        cause = %cause,
        "storage error"
    );
}
