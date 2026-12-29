//! Sunrise core public API.
//!
//! Implements `docs/01-architecture/shared-core.md`. The [`Core`] type is the
//! single entry point UIs use: `open` the vault, `submit` commands, run
//! `query`s, observe `changes`/`sync_status`. `close` runs the graceful
//! shutdown.
//!
//! Determinism rules (per spec):
//! 1. No clock access except via `CoreConfig::clock`. Enforced by the
//!    `disallowed-methods` entries in `clippy.toml` (`SystemTime::now`,
//!    `Instant::now`, and jiff's host-zone reads), which `mise run
//!    rust-clippy` denies. The two production reads in [`config`] (the
//!    wall clock in `SystemClock`, the host zone) each carry their own
//!    narrowly-scoped `#[allow]`.
//! 2. No filesystem access except via `CoreConfig::storage`, with two
//!    exceptions this crate does make directly and which
//!    `.github/scripts/core-filesystem-gate.py` allows by name: the OS
//!    advisory lock in [`vault_lock`], and the `/etc/localtime` read in
//!    [`config`] that recovers the host's zone name. Everything else goes
//!    through the storage handle.
//! 3. No randomness except via `CoreConfig::rng`. Enforced twice: by the
//!    `rand::rng`, `rand::random` and `rand::make_rng` entries in
//!    `clippy.toml`, and by the CI `Determinism gate`'s grep (`mise run
//!    determinism-rng`), which also covers the crates that do not depend on
//!    `rand` and catches the older `thread_rng()`, bare or qualified.
//! 4. No threads spawned except by the core's tokio runtime. No gate checks
//!    this rule: nothing rejects a `std::thread::spawn` in this crate, so it
//!    holds only by review.
//!
//! Merge model: every entity is a copy-on-write version DAG and its row is
//! the fold of that DAG, written only by the fold (ADR-0065,
//! `docs/11-adr/0065-copy-on-write-entity-versions.md`). The fold lives in
//! `engine::merge`, whose module doc is the place to start.
//!
//! Single-writer guarantee: exactly one [`Core`] per vault path per
//! process. Enforced by two mechanisms: an OS advisory lock on
//! `<vault>/core.lock` (`std::fs::File::try_lock`: `flock` on Unix,
//! `LockFileEx` on Windows)
//! for cross-process exclusion, plus a process-local registry of canonicalized
//! vault paths for same-process exclusion — which the OS lock alone cannot
//! guarantee, since `flock` degrades to per-process `fcntl` semantics over
//! NFS. The OS releases its half on process death by any means, so a crash
//! cannot strand the vault. See [`vault_lock`].

#![forbid(unsafe_code)]
#![warn(missing_docs)]
// The Core API is async by design (the FFI seam expects async); a few methods
// don't await internally yet, hence `unused_async`. Clippy 1.100 reports the
// same inherent `impl Core` methods under `unused_async_trait_impl` too, and
// its suggested `std::future::ready` would run each method's work at the call
// instead of at the first poll, so that lint is allowed for the same reason.
// The remaining entries are style-only.
//
// `clippy::disallowed_methods` is deliberately NOT allowed here. It is the
// determinism gate from docs/01-architecture/shared-core.md, and this is the
// crate that gate exists to protect — a blanket allow disabled it in exactly
// the wrong place. The two legitimate clock call sites carry their own
// narrowly-scoped `#[allow]` with a justification.
#![allow(
    clippy::doc_markdown,
    clippy::missing_errors_doc,
    clippy::module_name_repetitions,
    clippy::unused_async,
    clippy::unused_async_trait_impl,
    clippy::map_unwrap_or,
    clippy::manual_let_else
)]

pub mod alerts;
pub mod attach;
mod blob_cache;
mod blob_fetch;
mod blob_removal;
mod blob_reupload;
mod blob_sync;
mod blob_transfer;
mod blob_upload;
mod bytes;
pub mod commands;
pub mod config;
pub mod conflicts;
pub mod control_op;
pub mod core;
// Test-only: the generator and its pins. The build's registry, which the
// writer reads, is `sunrise_cbor::version::DOC_SCHEMA_FINGERPRINTS`.
#[cfg(test)]
mod doc_schema;
pub mod engine;
pub mod events;
pub mod export;
pub mod feature;
mod identity_chain_sync;
pub mod inner_op;
mod key_bundle_sync;
pub mod keychain;
pub mod queries;
mod relay_intents;
mod relay_standing;
mod snapshot_sync;
pub mod sync_driver;
#[cfg(test)]
mod test_support;
pub mod unlock;
pub mod vault_lock;

pub use alerts::{DeadlineCandidate, SecurityEvent, SecurityEventKind, SharedChange};
pub use attach::{AttachError, AttachPreview, NewAttachment, ThumbnailImage};
pub use blob_cache::{auto_fetch_policy, AutoFetchPolicy, CacheUsage, NetworkClass};
pub use blob_sync::AUTO_FETCH_MAX_BYTES;
pub use blob_transfer::{AttachmentTransfer, TransferDirection};
pub use blob_upload::UploadHold;
pub use commands::{
    BulkTaskAction, BulkTaskItem, Command, CommandResult, FocusStartDraft, ImportedFields,
    TimeZoneChange, Withdrawal, WithdrawalOutcome,
};
pub use config::{
    Clock, CoreConfig, HlcClock, MonotonicHlc, ReportedZoneClock, Rng, SystemClock, SystemRng,
};
pub use conflicts::{
    BadVersionRef, ConflictClass, ConflictWrite, DeletedEdit, EntityConflict, VersionRef,
    WriteOrigin,
};
pub use control_op::{
    DeviceFeaturesPayload, DeviceKeyRequestPayload, DeviceReadBoundPayload,
    DeviceRevokeByIdentityPayload, DeviceRevokePayload, DeviceRevokeWithdrawByIdentityPayload,
    DeviceRevokeWithdrawPayload, IdentityFollowPayload, IdentityTransitionPayload,
    KeyEnvelopePayload, KeyShare, Recipient, RevokeReason, RosterEntry, VaultRequiresPayload,
};
pub use core::{
    AcceptedStream, Core, CoreError, PlanCommitResult, PlanUndoResult, ReceivedShare,
    SharedApplied, SharedPending, SharedRead, SharedStreamReader, TaskPlaceStatus, PLAN_CACHE_SIZE,
};
pub use engine::{
    moved_marks, BootstrapError, BootstrapPreferences, ChainIntegrity, CompactionPolicy,
    CompactionReport, EndedShare, Engine, EngineError, Facet, FailureClass, KeyBundleApplied, Mark,
    Marked, PlanCommitId, PlanError, PlanField, PlanUndoSkip, RebuildReport, Replay, SearchReindex,
    ShareEnd, SnapshotApplied, SnapshotRefusal, StreamShare, Submitted, BOOTSTRAP_FILE,
    PLAN_UNDO_HISTORY, SNAPSHOT_FORMAT_V,
};
pub use events::{
    AttachmentFetchOutcome, AttachmentFetchState, DomainEvent, ForkedStream, RelayBehind,
    RelayRepair, StreamNeedsUpdate, SyncStatus,
};
pub use feature::{
    FeatureScope, MissingFeature, FIELD_OPS_FEATURE, PLACE_FEATURE,
    ROUTINE_AFTER_COMPLETION_FEATURE, ROUTINE_ALL_DAY_FEATURE, ROUTINE_DEADLINES_FEATURE,
    ROUTINE_SHIFT_POLICY_FEATURE, SHIFT_FEATURE,
};
pub use keychain::{IdentitySigningKey, KeySource, Keychain, KeychainError, SuccessorPublics};
pub use queries::{
    ActionableTask, BlockerChoice, BlockerRow, ContextRow, DayToPlan, DeviceRow, FocusPlanRow,
    FocusSessionRow, ParkedOpCount, PlannerDay, Query, QueryResult, SavedViewResult, SearchGroup,
    SearchHit, SearchNotice, SearchResults, StreamRow, TaskLateness, TaskToPlan, TodayRow,
    TriageRow, Unplanned,
};
pub use relay_intents::RelayReinstatement;
/// What [`CoreError::Db`] carries, and the copies of a vault kept beside it
/// ([`Core::vault_backups`]): named here so a client that branches on why a
/// vault would not open needs no dependency on the storage crate.
pub use sunrise_storage::{BackupKind, DbError, MigrationRecord, VaultBackup};
/// What a vault says about itself with no key ([`Core::vault_facts`]), and
/// the vaults set aside beside one ([`Core::set_aside_vaults`]).
pub use sunrise_storage::{SetAsideVault, VaultCard, VaultFacts};
/// A vault snapshot and what checking one found ([`Core::create_snapshot`],
/// [`Core::verify_snapshot`]).
pub use sunrise_storage::{
    Snapshot, SnapshotKind, SnapshotMeta, SnapshotProblem, SnapshotVerification,
};
pub use sync_driver::{
    BoxTransport, ConnectFuture, CredentialRead, SyncConfig, TokenSource, TransportFactory,
};
pub use unlock::{IdentitySeed, Unlock};
pub use vault_lock::{VaultLock, VaultLockError};
