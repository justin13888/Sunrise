//! Sync session vocabulary + transport trait.
//!
//! Per `docs/05-sync/`. This crate holds only the transport-agnostic pieces
//! the sync driver needs; the driver itself — connection lifecycle, cursor
//! tracking, and outbound queueing — lives in `sunrise-core::sync_driver`,
//! and the durable outbox is `sunrise_storage::Outbox`.
//!
//! Surface:
//! - [`SyncState`] — the session state a driver reports to the UI.
//! - [`Backoff`] — exponential backoff with jitter.
//! - [`TokenSource`] — the shared, swappable bearer a session presents, and
//!   [`CredentialRead`], one read of it that a connect attempt carries.
//! - [`Transport`] — async trait the driver drives.
//! - [`DeviceSigner`] — the device binding a transport puts on every request.
//! - [`SseTransport`] — the production SSE + POST client transport (`sse`
//!   feature).

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(
    clippy::doc_markdown,
    clippy::missing_errors_doc,
    clippy::module_name_repetitions
)]

pub mod backoff;
pub mod credential;
pub mod signer;
#[cfg(feature = "sse")]
pub mod sse;
pub mod state;
pub mod transport;

pub use backoff::Backoff;
pub use credential::{CredentialRead, TokenSource, TokenWatch};
pub use signer::DeviceSigner;
#[cfg(feature = "sse")]
pub use sse::SseTransport;
pub use state::SyncState;
pub use transport::{
    BlobChunk, BlobCommit, BlobRemoval, BlobRestored, DeviceStanding, DeviceStandings,
    IdentityChainPinned, KeyBundlePin, KeyBundlePinned, ReinstateOutcome, RelayHeads, RemovedBlob,
    RemovingOp, RevokeOutcome, SnapshotPin, SnapshotPinned, ToldRevocation, Transport,
    TransportError,
};
