//! The relay's REST client, generated from the API description, and the
//! account/device bootstrap that finally calls it.
//!
//! # Why this crate exists
//!
//! ADR-0021 opens with the finding that motivated the whole port: **nothing in
//! the workspace called the REST API**. Not the CLI, not the macOS app, not
//! `sunrise-core-bindings`. `sunrise-onboarding` (since folded into
//! `sunrise-client-core`) declared `AccountCreateRequest` and `AccountInfo`
//! and made no HTTP call with them. The account-and-device
//! bootstrap the crypto design depends on was specified, served, and never
//! invoked — and nothing detected that, because a route with no caller fails no
//! test.
//!
//! This is the caller.
//!
//! # What it depends on
//!
//! The wire and nothing above it: the generated client, and `sunrise-http-sig`
//! for the device binding. It names no engine. The flows that orchestrate a
//! vault and the relay together (account bootstrap, recovery) are
//! `sunrise-client-core`'s and call down into this crate, never the reverse.
//!
//! # Generated, not written
//!
//! [`api`] is emitted by `spargen` from `schemas/generated/openapi.v1.json` at build time:
//! typed models, one method per operation, typed errors. Nothing here transcribes
//! a request shape by hand, so the drift ADR-0021 catalogued — nine CDDL blocks
//! that had wandered from the handlers — has no place to happen. The
//! description is generated from the handlers and the client is generated from
//! the description.
//!
//! spargen embeds its runtime support into the generated module, so the
//! `spargen` crate itself is a build dependency only and never reaches a
//! consumer's runtime tree.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

/// The generated client: models, operations and typed errors.
///
/// Regenerated on every build from the committed description, so it is never
/// reviewed as a diff — what is reviewed is the description it comes from.
///
/// The workspace's lints do not apply here, deliberately. They are a style
/// contract between people writing code, and nobody writes this: linting it
/// would mean either editing generated output — which the next build discards —
/// or holding a generator to a house style it has never seen. spargen puts
/// `#![forbid(unsafe_code)]`-equivalent attributes on everything it emits, which
/// is the one guarantee that does have to hold.
///
/// The three `rustdoc::` entries are the same argument one layer along, and they
/// were added when `mise run rust-doc` started denying rustdoc warnings. The
/// generated `api.rs` documents public wrappers in terms of the private
/// `MaybeSend`/`MaybeSync`/`send` helpers spargen emits beside them, and links
/// a `Response` that lives in the runtime support module. Every one of those is
/// spargen's output shape rather than a broken reference someone here wrote, so
/// the honest options are to allow them or to hold a generator to a house style
/// it has never seen — the same fork this attribute already resolved for
/// clippy. If spargen ever qualifies those paths, delete these three lines and
/// the gate will say so.
#[allow(
    missing_docs,
    unreachable_pub,
    missing_debug_implementations,
    clippy::all,
    clippy::pedantic,
    rustdoc::broken_intra_doc_links,
    rustdoc::private_intra_doc_links,
    rustdoc::redundant_explicit_links
)]
pub mod api {
    include!(concat!(env!("OUT_DIR"), "/api.rs"));
}

pub mod account;
mod bootstrap;
pub mod bounded;
pub mod grants;
mod push;
mod recovery;
mod rename;

pub use account::{
    decode_public_key, decode_recovery_blob, encode_public_key, encode_recovery_blob,
    AccountCreateRequest, PublicKeyError,
};
pub use bootstrap::{bootstrap, register_device, BootstrapError, BootstrapOutcome, DeviceIdentity};
pub use push::{register_push_token, PushTokenError, PushTokenRegistration};
pub use recovery::{RecoveryMaterial, RelayRecovery, RelayRefusal, RetiredCode};
pub use rename::{rename_device, RenameError};

/// The generated client for the relay at `base_url`, carrying `bearer` as the
/// account's bearer token.
///
/// `AccountToken` is the scheme's name in `components.securitySchemes`, which
/// the generated client matches each operation's `security` requirement
/// against. A missing required credential is a request-construction error
/// rather than a silent 401.
///
/// # Errors
/// What the generated client reports, in its own words, when `base_url` is not
/// a usable origin. Every caller folds that into its own error as text, so the
/// text is what this returns rather than the generated error's large enum.
pub(crate) fn client(base_url: &str, bearer: &str) -> Result<api::Client, String> {
    Ok(api::Client::new(base_url)
        .map_err(|e| e.to_string())?
        .with_credential(
            "AccountToken",
            api::Credential::Bearer(api::SecretString::from(bearer.to_owned())),
        ))
}

/// Whether `error` is a request that failed inside the send, before any
/// response: a connection refused, reset, or closed without an answer.
///
/// The generated client files that class — reqwest's request error — under
/// [`api::Error::RequestConstruction`], beside the causes that are raised
/// before anything is sent and fail the same way every time: a missing
/// credential, a token provider that failed, a header or body that would not
/// encode. Only the first is the network's, and only this crate names
/// `reqwest`, so the test that tells them apart lives here.
///
/// A request this is true for may have reached the relay, so a caller that
/// retries it must be one whose call is safe to repeat.
pub fn failed_in_send<E>(error: &api::Error<E>) -> bool {
    let api::Error::RequestConstruction(cause) = error else {
        return false;
    };
    std::error::Error::source(cause)
        .and_then(|source| source.downcast_ref::<reqwest::Error>())
        .is_some_and(reqwest::Error::is_request)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_client_is_built_only_for_a_usable_origin() {
        assert!(super::client("https://relay.example", "token").is_ok());
        let refused = super::client("not an origin", "token").expect_err("no scheme or host");
        assert!(
            !refused.is_empty(),
            "the refusal carries the client's words"
        );
    }

    /// A cause raised before the send is never the network's, even when it is
    /// a reqwest error: only reqwest's request class is.
    #[test]
    fn only_a_send_that_failed_is_a_failure_in_the_send() {
        use super::{api, failed_in_send};

        let built = reqwest::Client::new()
            .get("http://relay.example")
            .header("x-bad", "line\nbreak")
            .build()
            .expect_err("a header value with a newline does not build");
        assert!(!built.is_request(), "{built:?}");
        assert!(!failed_in_send(&api::Error::<()>::request_construction(
            built
        )));
        assert!(!failed_in_send(&api::Error::<()>::request_message(
            "a parameter did not encode"
        )));
    }
}
