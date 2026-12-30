//! Command/query engine pipeline.
//!
//! Translates a [`Command`] into:
//! 1. a new op-id (ULID; high 48 bits = clock, low 80 bits = RNG),
//! 2. a CBOR-encoded inner-op blob (the canonical op record),
//! 3. an op log row whose envelope blob is a sealed, signed
//!    [`sunrise_crypto::OpEnvelope`]: the inner op encrypted under the
//!    Stream key for its epoch, stamped with its chain fields (ADR-0043),
//!    and signed with this device's `D_S` (`Engine::ops_insert_at`), the
//!    same bytes a peer receives,
//! 4. the fold of that op into the projection, through the merge a received
//!    op takes (`write::append_and_fold`, ADR-0065 §5): no command writes a
//!    row itself, and
//! 5. a side-effect-free `CommandResult` returned to the caller.
//!
//! All five happen inside one `BEGIN IMMEDIATE` transaction.
//!
//! Read queries (Today, Inbox, StreamTasks, EntityById) materialise
//! results from the same tables; they do not re-read the op log.
//!
//! The engine is parameterized over a [`crate::config::Clock`] and
//! [`crate::config::Rng`], so tests inject fakes and the engine remains
//! deterministic.
//!
//! ## Module map
//!
//! This module is a directory because one file of it was six impl blocks and
//! ninety free functions. The split follows what the code *touches*, not what
//! calls it: `oplog` is everything that writes the log and the outbox, `lww`
//! the one merge rule and the dispatcher that applies it, `merge` the per-field
//! fold and the only writers of an entity row, `write` the local half that
//! appends a command's op and folds it, `sync` the receive half, `park` the
//! ops that half keeps unapplied and replays after an upgrade, `ids` the
//! shared encode/decode primitives, and one module per entity family —
//! `task`, `stream`, `context`, `routine`, `focus`, `block`, `attachment`
//! — each a command path and its reads, plus `review`, `notify`, the
//! cross-entity reads in `query`, and `zone`, the reader's time zone every
//! family resolves against. A cap lives beside the one module that reads it.
//!
//! What stays here is the seam: the error, the type, the meta stream id several
//! modules read, the constructors, and the two dispatchers — [`Engine::apply`] and
//! [`Engine::query`] — which are the one place that has to name every other
//! module.

use crate::bytes::hex_short;
use crate::commands::{Command, CommandResult};
use crate::config::{Clock, HlcClock, Rng};
use crate::feature::Feature;
use crate::inner_op::InnerOpError;
use crate::keychain::Keychain;
use crate::queries::{Query, QueryResult};
use rusqlite::params;
use std::sync::Arc;
use sunrise_cbor::hlc::Hlc;
use sunrise_crypto::decode_envelope;
use sunrise_id::{EntityKind, EntityRef};
use sunrise_storage::Db;
use thiserror::Error;

mod attachment;
mod block;
mod blockers;
mod chain;
mod compaction;
mod conflicts;
mod context;
mod day_schedule;
mod deferred;
mod export;
mod features;
mod focus;
mod groups;
mod identity;
mod identity_chain;
mod identity_contest;
mod ids;
mod joined_fork;
mod key_bundle;
mod key_request;
mod key_statements;
mod lateness;
mod leap;
mod lww;
mod merge;
mod notify;
mod oplog;
mod park;
mod passed;
mod place;
mod planner;
mod planted;
mod preferences;
mod query;
mod rebuild;
mod relay_lag;
mod replay;
mod resting;
mod restored;
mod review;
mod revocation;
mod revocation_authority;
mod revocation_ledger;
mod revocation_read_bound;
mod revocation_withdraw;
mod routine;
mod saved_view;
mod search;
mod share_grant;
mod shared_replica;
mod shared_stream;
mod shift;
mod snapshot;
mod standing;
mod stream;
mod sync;
mod task;
mod task_order;
#[cfg(test)]
mod tests;
mod triage;
mod upcoming;
mod write;
mod zone;

// `META_STREAM` is named from outside `engine` — `core/`, `keychain/`,
// `inner_op.rs` and `key_bundle_sync.rs` — so the path it names has to keep resolving across this
// split. It stays defined below.
pub(crate) use self::attachment::read_attachment;
pub use self::chain::ChainIntegrity;
pub use self::compaction::{CompactionPolicy, CompactionReport};
pub(crate) use self::compaction::{PinMayLack, Reach};
pub(crate) use self::groups::{LogKeys, ShareKeys};
pub use self::identity_chain::ChainSeeded;
pub(crate) use self::joined_fork::UNJOINED_STREAMS;
pub use self::key_bundle::KeyBundleApplied;
pub(crate) use self::key_bundle::{KeyBundlePlan, PinnedKeyBundle};
use self::lww::LwwStamp;
#[cfg(test)]
pub(crate) use self::merge::FOLD_V;
pub(crate) use self::park::newer_schema;
pub use self::planner::{
    PlanCommitId, PlanError, PlanField, PlanUndoSkip, PlanUndone, PLAN_UNDO_HISTORY,
};
pub use self::preferences::{BootstrapError, BootstrapPreferences, BOOTSTRAP_FILE};
#[cfg(test)]
pub(crate) use self::rebuild::check::{
    disable as stop_checking_the_rebuild, enable as check_rebuild_after_every_write,
    pause as pause_rebuild_check,
};
pub use self::rebuild::RebuildReport;
pub(crate) use self::relay_lag::RelayLag;
pub use self::replay::{moved_marks, Facet, FailureClass, Mark, Marked, Replay, Submitted};
pub(crate) use self::revocation::{adopt_sponsor_read_bounds, read_bounds_for_pairing};
pub use self::search::SearchReindex;
pub use self::share_grant::{EndedShare, ShareEnd, StreamShare};
pub(crate) use self::shared_replica::ReplicaApply;
#[cfg(test)]
pub(crate) use self::snapshot::snapshot_reach;
pub(crate) use self::snapshot::RevisedBy;
pub(crate) use self::snapshot::{covers, ForkJoined, PinClaim, PinMemory, RelayReach};
pub use self::snapshot::{SnapshotApplied, SnapshotRefusal, StreamRecord, SNAPSHOT_FORMAT_V};
pub(crate) use self::standing::Standings;

/// Vault-meta op-log stream id: 16 zero bytes.
///
/// Routing: Stream lifecycle ops (create/update/delete), all routine ops, review
/// snapshots and the control op families are logged under this meta stream,
/// while task ops are logged under their owning Stream's id.
///
/// It is an ordinary member of the rotation set: revoking a device mints a new
/// epoch here as it does for every other stream, so the *shape* of the account
/// rotates along with its contents rather than staying on a fixed key forever.
///
/// That is a property of the rotation, not a bound on a revoked device — this
/// build seals every epoch to the account identity as well, and every paired
/// device holds `ID_D_priv`, so a revoked device reads the new meta epoch like
/// any other. Bounding it is `#76`.
///
/// The private key domain (once the Inbox) no longer shares this id: see
/// [`sunrise_domain::PRIVATE_DOMAIN_BYTES`].
pub(crate) const META_STREAM: [u8; 16] = sunrise_domain::META_DOMAIN_BYTES;

/// Engine error. Maps to `CoreError::Engine` at the public API.
#[derive(Debug, Error)]
pub enum EngineError {
    /// Underlying SQLite/storage failure.
    #[error("storage: {0}")]
    Storage(#[from] sunrise_storage::DbError),
    /// SQL error during a transaction.
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// Domain validation rejected the input.
    #[error("validation: {0}")]
    Validation(#[from] sunrise_domain::ValidationError),
    /// Op-log error.
    #[error("op-log: {0}")]
    OpLog(#[from] sunrise_storage::OpLogError),
    /// CBOR encode/decode failure for an inner-op blob.
    #[error("cbor: {0}")]
    Cbor(String),
    /// Inner-op CBOR codec failure.
    #[error("inner-op: {0}")]
    InnerOp(#[from] InnerOpError),
    /// Target entity not found.
    #[error("not found: {0}")]
    NotFound(String),
    /// Invalid state transition or policy violation.
    #[error("invalid: {0}")]
    Invalid(String),
    /// A stream snapshot a newer build wrote holds what this build cannot
    /// read, so all of it was refused (ADR-0083 §4). Updating Sunrise reads
    /// it.
    #[error("a newer version of Sunrise wrote this stream's snapshot ({0})")]
    NewerBuild(&'static str),
    /// A stream snapshot record was refused, and nothing it states was
    /// applied. `kind` says whether it can ever apply here; `why` is for a
    /// person.
    #[error("invalid: snapshot: {why}")]
    SnapshotRefused {
        /// Which check failed.
        kind: SnapshotRefusal,
        /// The check in words.
        why: String,
    },
    /// A remote op envelope was malformed, failed verification, or failed to
    /// decrypt (bad magic / signature / AEAD / non-canonical inner CBOR).
    ///
    /// Maps to [`sunrise_error::ErrorCode::SyncOpInvalid`] at the public API.
    #[error("remote op invalid: {0}")]
    RemoteOpInvalid(String),
    /// This vault holds keys at a remote op's `(stream, epoch)`, and none opens
    /// it. Two devices can have minted one epoch, so the key that does may
    /// still arrive; an op of an epoch no key is held at waits for it instead.
    ///
    /// Maps to [`sunrise_error::ErrorCode::SyncOpInvalid`] at the public API.
    #[error("remote op invalid: no key at this (stream, epoch) opens the envelope")]
    RemoteOpWrongKey,
    /// A remote op envelope names a `device_id` that is not present in the
    /// local `devices` table.
    ///
    /// Since ADR-0024 a device becomes known by publishing its identity-signed
    /// cert as a `DeviceCertPublish` op, not by a local `TrustDevice` command.
    ///
    /// Maps to [`sunrise_error::ErrorCode::SyncOpInvalid`] at the public API:
    /// the op decoded but failed a semantic (trust) check.
    #[error("remote op from unknown device")]
    UnknownDevice,
    /// Keychain failure while resolving or absorbing a Stream key.
    #[error("keychain: {0}")]
    Keychain(String),
    /// A command named the vault-meta stream, or the private key domain
    /// (ADR-0046 §2), where an ordinary Stream belongs.
    ///
    /// The vault-meta stream is the control log — device certs, key envelopes,
    /// Stream and Context lifecycle. It is addressable as an [`EntityRef`] of
    /// kind `Stream` because [`EntityRef::new`] does not police the bytes, and
    /// every draft and patch that carries a `stream_id` crosses the UniFFI
    /// seam, so any binding can name it. Nothing good happens if one does: a
    /// Task routed there would take a sequence number the control ops
    /// themselves are counting, and a Stream parented there would be a child
    /// of a row that is not a Stream.
    ///
    /// Its own variant rather than an [`Self::Invalid`] string, because a
    /// caller that can build this ref can build it again and deserves to
    /// switch on the refusal rather than parse it.
    #[error("the vault-meta stream and the private domain are not ordinary Streams")]
    ReservedStream,
    /// The vault requires `feature`, this build does not have it, and the
    /// command would write an entity the feature's scope covers
    /// (ADR-0045 §8).
    ///
    /// The command wrote nothing. Reads and sync are unaffected; updating
    /// Sunrise clears it. Maps to
    /// [`sunrise_error::ErrorCode::DocFeatureMissing`] at the public API.
    #[error("this vault uses `{feature}`, which this version of Sunrise does not have")]
    FeatureMissing {
        /// The feature id.
        feature: String,
    },
    /// Enabling `feature` would leave these non-revoked devices unable to
    /// write the data it covers, because none of them has said it supports
    /// it (ADR-0045 §7). Nothing was emitted.
    ///
    /// The caller asks the user, naming the devices, and retries with
    /// confirmation.
    #[error("enabling `{feature}` needs {} other device(s) to update first", devices.len())]
    FeatureUnsupportedByDevices {
        /// The feature being enabled.
        feature: String,
        /// The devices that lack it, by id.
        devices: Vec<[u8; 16]>,
    },
}

/// One command-application pipeline.
///
/// Owns no state of its own, but it is not a stateless *type*. Three of its four
/// fields are read-only injected sources a test replaces to get deterministic
/// op-ids and stamps: `clock`, `hlc` and `rng`. The fourth, `keychain`, is a
/// shared [`Keychain`] whose Stream-key cache is a `Mutex<HashMap<…>>` written
/// through `&self` by the `cache_insert` that both
/// [`Keychain::mint_epoch`](crate::keychain::Keychain::mint_epoch) and
/// [`Keychain::absorb_stream_key`](crate::keychain::Keychain::absorb_stream_key)
/// call. So cloning an `Engine` hands out a second view of one keychain rather
/// than an independent pipeline.
///
/// That the cache is interior-mutable is deliberate, and why — including why it
/// is allowed to be a superset of the `stream_keys` table — is documented on the
/// `Keychain::cache` field itself rather than re-argued here.
#[derive(Clone)]
pub struct Engine {
    clock: Arc<dyn Clock>,
    hlc: Arc<dyn HlcClock>,
    rng: Arc<dyn Rng>,
    keychain: Arc<Keychain>,
    /// The features this build supports: [`crate::feature::FEATURES`], or a
    /// test's stand-in for an older or newer build.
    features: &'static [Feature],
    /// The last reader's zone the clock named that the tzdb resolved, kept so
    /// a later unresolvable name reads in it rather than in UTC
    /// ([`Engine::device_zone`]). Process memory only: a client reports its
    /// zone on every vault open (`docs/10-cross-cutting/time.md` §7). Shared
    /// by every clone, which reads the same clock.
    last_zone: Arc<parking_lot::Mutex<Option<jiff::tz::TimeZone>>>,
    /// The keys a snapshot record of a member was found to need and that are not here,
    /// for the next [`Engine::request_missing_keys`].
    lacked: Arc<parking_lot::Mutex<key_request::Lacked>>,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("device_id", &hex_short(&self.keychain.device_id()))
            .finish_non_exhaustive()
    }
}

impl Engine {
    /// Construct. The keychain supplies the device id + signing key used to
    /// seal every op envelope.
    #[must_use]
    pub fn new(
        clock: Arc<dyn Clock>,
        hlc: Arc<dyn HlcClock>,
        rng: Arc<dyn Rng>,
        keychain: Arc<Keychain>,
    ) -> Self {
        Self {
            clock,
            hlc,
            rng,
            keychain,
            features: crate::feature::FEATURES,
            last_zone: Arc::new(parking_lot::Mutex::new(None)),
            lacked: Arc::default(),
        }
    }

    /// This engine, as a build that supports exactly `features`.
    ///
    /// Tests use it to stand one vault up under an older build (fewer
    /// features) and a newer one (more) without compiling two.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_features(mut self, features: &'static [Feature]) -> Self {
        self.features = features;
        self
    }

    /// Construct with the causal clock derived from `clock`.
    ///
    /// The shape a caller wants when it has no reason to substitute the HLC
    /// independently of the wall clock: skew `clock` and the HLC skews with it.
    #[must_use]
    pub fn from_clock(clock: Arc<dyn Clock>, rng: Arc<dyn Rng>, keychain: Arc<Keychain>) -> Self {
        let hlc = Arc::new(crate::config::MonotonicHlc::new(Arc::clone(&clock)));
        Self::new(clock, hlc, rng, keychain)
    }

    /// Restore this device's HLC from the op log, so that what it emits after
    /// a restart sorts above what it emitted before one.
    ///
    /// `MonotonicHlc` starts at `Hlc::default()` — `(0, 0)` — and nothing
    /// advances it except stamping an op or absorbing a peer's. The physical
    /// half is therefore not the wall clock but `max(wall clock, every stamp
    /// absorbed this process)`, and `Hlc::receive` admits a peer up to
    /// `MAX_DRIFT_MS` ahead of local time. A device that has heard from a peer
    /// whose clock leads sits above its own clock for as long as the lead
    /// lasts; from a zero start after a restart it drops back to the wall
    /// clock, and everything it emits for the next few minutes sorts *below*
    /// ops it emitted before the restart.
    ///
    /// `lww_wins` compares `hlc` before `device` or `seq`, so that inversion is
    /// not the tie `seq` exists to break: the device's newer op loses to its own
    /// older one on every replica that merges both, while the origin — which
    /// runs no LWW gate on its own writes — keeps the new value. Silent
    /// divergence, from an ordinary backgrounded-app restart.
    ///
    /// The op log is the right source because `ops.ts_ms` **is** the stamp's
    /// physical half for every row: the local emit path writes
    /// `hlc.physical_ms` for an op this device mints and
    /// [`Self::apply_remote_all`] writes `env.hlc.physical_ms` for one it
    /// absorbs. Every durable stamp elsewhere — a materialized row's `lww_*`
    /// columns, a `device_revocations` cut — was carried by an op, so the log
    /// dominates all of them and no other table needs reading.
    ///
    /// The logical half is not a column, so it comes from decoding the
    /// envelopes at that one millisecond. That is a handful of rows — usually
    /// one — and it is needed: priming the physical half alone would leave a device
    /// that emitted `(t, 5)` before the restart emitting `(t, 1)` after it,
    /// which is the same inversion in the other half of the pair. An envelope
    /// that will not decode is skipped rather than fatal — it cannot have been
    /// applied, and refusing to open the vault over one is a worse answer than
    /// ignoring it.
    ///
    /// Both queries want `ops_by_ts` (migration 0021), and this is the only
    /// caller that does. Without it they are two full scans of the widest table
    /// in the vault, decrypted a page at a time, on **every** open, and the
    /// cost grows for the life of the vault: measured at 18.1 ms for a 10k-op
    /// log, 183 ms at 100k and 2.01 s at 1M, against about 60 us at all three
    /// sizes with the index (issue #156;
    /// `crates/sunrise-bench/benches/vault_open.rs` re-derives it, and
    /// toggles the index itself so it still reads on both sides of 0021).
    ///
    /// See ADR-0036 (`docs/11-adr/0036-hlc-restored-at-open.md`) for the
    /// decision, including why this is a restore rather than the durable write
    /// on the op path ADR-0016 priced and declined.
    ///
    /// # Errors
    /// Storage failures reading the log.
    pub fn prime_hlc(&self, db: &Db) -> Result<(), EngineError> {
        let conn = db.conn();
        // A compaction floor keeps the stamp of the op at its seq, which
        // bounds every op it covers (ADR-0059). Compaction keeps each tip's
        // row, but a floor a snapshot set may cover ops this replica never
        // held, so the clock is primed from both.
        if let Some(floor) = compaction::max_floor_hlc(conn)? {
            self.hlc.prime(floor);
        }
        let max_ms: Option<i64> = conn.query_row("SELECT MAX(ts_ms) FROM ops", [], |r| r.get(0))?;
        let Some(physical_ms) = max_ms.and_then(|v| u64::try_from(v).ok()) else {
            return Ok(());
        };
        let mut stmt = conn.prepare("SELECT envelope FROM ops WHERE ts_ms = ?")?;
        let mut rows = stmt.query(params![max_ms])?;
        let mut logical = 0u32;
        while let Some(row) = rows.next()? {
            let bytes: Vec<u8> = row.get(0)?;
            if let Ok(env) = decode_envelope(&bytes) {
                if env.hlc.physical_ms == physical_ms {
                    logical = logical.max(env.hlc.logical);
                }
            }
        }
        self.hlc.prime(Hlc {
            physical_ms,
            logical,
        });
        Ok(())
    }

    /// Mint the LWW stamp for an op this device is about to emit.
    ///
    /// Called ONCE per emitted op: [`HlcClock::send`] is strictly increasing,
    /// so calling it twice for one op would stamp two of its rows differently
    /// and make the op non-atomic under merge.
    ///
    /// The converse matters just as much where **one command emits two ops**
    /// (a completion plus its streak advance; a routine skip plus its task
    /// tombstone). Each row must be stamped with the stamp of the op that
    /// carries it, because that is the stamp every remote replica will write
    /// when the op merges — `materialize_remote` reads it off the envelope.
    /// Stamping a row with its sibling's stamp leaves the origin holding
    /// different `lww_*` columns from everyone else, and the next concurrent
    /// edit then resolves differently there than elsewhere.
    fn lww_stamp(&self, seq: u64) -> LwwStamp {
        LwwStamp {
            hlc: self.hlc.send(),
            device: self.keychain.device_id(),
            seq,
        }
    }

    /// This device's keychain (device id, signing key, cert). Used by the sync
    /// driver / trust flows on `Core`.
    pub(crate) fn keychain(&self) -> &Keychain {
        &self.keychain
    }

    /// Apply a command end-to-end inside a single transaction.
    ///
    /// # Errors
    /// - [`EngineError::FeatureMissing`] when the vault requires a feature
    ///   this build lacks and the command would write an entity its scope
    ///   covers. The refusal is made where each op is sealed, so it covers
    ///   every op a command writes, and the transaction it aborts leaves
    ///   nothing behind.
    /// - [`EngineError::FeatureUnsupportedByDevices`] when the command
    ///   would make the vault require a feature another device lacks, and
    ///   the caller has not confirmed it.
    /// - [`EngineError::Validation`] for a draft or patch the domain rejects.
    /// - [`EngineError::NotFound`] for a command naming an entity this
    ///   replica does not hold.
    /// - [`EngineError::Invalid`] for a state transition or policy the
    ///   command breaks, and [`EngineError::ReservedStream`] for one naming
    ///   the vault-meta stream or the private domain as an ordinary Stream.
    /// - Storage, op-log and CBOR failures from the transaction.
    pub fn apply(&self, db: &mut Db, cmd: Command) -> Result<CommandResult, EngineError> {
        let result = self
            .dispatch(db, cmd)
            .map_err(EngineError::lift_seal_refusal);
        #[cfg(test)]
        self.check_rebuild_after_write(db);
        result
    }

    // One arm per command and nothing else: its length is the command set's.
    #[allow(clippy::too_many_lines)]
    fn dispatch(&self, db: &mut Db, cmd: Command) -> Result<CommandResult, EngineError> {
        match cmd {
            Command::CreateTask(d) => self.create_task(db, d),
            Command::ImportTask {
                source,
                external_id,
                draft,
            } => self.import_task(db, &source, &external_id, draft),
            Command::UpdateTask { id, patch } => self.update_task(db, id, patch),
            Command::SetBlocker { id, blocker, waits } => self.set_blocker(db, id, blocker, waits),
            Command::CompleteTask(id) => self.complete_task(db, id),
            Command::DeferTaskTo { id, to } => self.defer_task(db, id, to),
            Command::DeleteTask(id) => self.delete_task(db, id),
            Command::BulkTasks(items) => self.bulk_tasks(db, items),
            Command::Triage { ids, action } => self.triage(db, &ids, &action),
            Command::Restore(id) => self.restore(db, id),
            Command::RestoreStream { id, items } => self.restore_stream(db, id, &items),
            Command::ResolveConflict {
                entity,
                field,
                value,
            } => self.resolve_conflict(db, entity, &field, value),
            Command::PromoteToStream { id, stream } => self.promote_task(db, id, stream),
            Command::CreateStream(d) => self.create_stream(db, d),
            Command::UpdateStream { id, patch } => self.update_stream(db, id, patch),
            Command::DeleteStream { id, disposition } => self.delete_stream(db, id, disposition),
            Command::MarkTriaged { ids } => self.set_triaged(db, &ids, true),
            Command::ReturnToInbox { ids } => self.set_triaged(db, &ids, false),
            Command::CreateContext(d) => self.create_context(db, &d),
            Command::UpdateContext { id, patch } => self.update_context(db, id, patch),
            Command::DeleteContext(id) => self.delete_context(db, id),
            Command::CreateRoutine(d) => self.create_routine(db, d),
            Command::UpdateRoutine { id, scope, patch } => {
                self.update_routine(db, id, scope, patch)
            }
            Command::DeleteRoutine(id) => self.delete_routine(db, id),
            Command::SkipRoutineOccurrence { id, occurrence_key } => {
                self.skip_routine_occurrence(db, id, &occurrence_key)
            }
            Command::UnskipRoutineOccurrence { id, occurrence_key } => {
                self.unskip_routine_occurrence(db, id, &occurrence_key)
            }
            Command::CreateBlock(d) => self.create_block(db, d),
            Command::ImportBlock {
                source,
                uid,
                draft,
                fields,
            } => self.import_block(db, &source, &uid, draft, fields),
            Command::UpdateBlock { id, scope, patch } => self.update_block(db, id, scope, patch),
            Command::DeleteBlock { id, scope } => self.delete_block(db, id, scope),
            Command::MergeBlocks { a, b } => self.merge_blocks(db, a, b),
            Command::BindTask {
                block,
                task,
                occurrence,
            } => self.bind_task(db, block, task, occurrence),
            Command::UnbindTask {
                block,
                task,
                occurrence,
            } => self.unbind_task(db, block, task, occurrence),
            Command::AttachFile(d) => self.attach_file(db, &d),
            Command::DetachFile(id) => self.detach_file(db, id),
            Command::MaterializeRoutines { now_ms } => self.materialize_routines(db, now_ms),
            Command::RevokeDevice { device_id, reason } => {
                self.revoke_device(db, device_id, reason)
            }
            Command::WithdrawRevocation { device_id } => self.withdraw_revocation(db, device_id),
            Command::FollowIdentity { identity, shown } => {
                self.follow_identity(db, identity, &shown)
            }
            Command::RenameDevice { nickname } => self.rename_this_device(db, &nickname),
            Command::RotateIdentity { keep_recovery_code } => {
                let out = if keep_recovery_code {
                    let conn = db.conn();
                    if self.can_replace_the_identity(conn)?
                        && self.a_removed_device_may_hold_the_code(conn)?
                    {
                        return Err(EngineError::Invalid(
                            "a device that was removed may hold the recovery code, so the code \
                             cannot be kept"
                                .into(),
                        ));
                    }
                    self.rotate_identity(db, None, true)?
                } else {
                    self.rotate_identity_retiring_code(db)?
                };
                Ok(CommandResult::new(
                    EntityRef::new(EntityKind::Identity, out.to_identity_id),
                    None,
                    out.op_id,
                    out.seq,
                ))
            }
            Command::RotateStreamKey { stream } => self.rotate_stream_key(db, stream),
            Command::StartFocus(d) => self.start_focus(db, d),
            Command::EndFocus {
                session,
                actual_focused_ms,
                completed_task,
            } => self.end_focus(db, session, actual_focused_ms, completed_task),
            Command::LogInterruption { session, reason } => {
                self.log_interruption(db, session, reason)
            }
            Command::SaveReviewSnapshot(d) => self.save_review_snapshot(db, d),
            Command::SetPreference { key, value, target } => {
                self.write_preference(db, &key, Some(&value), target)
            }
            Command::ClearPreference { key, target } => {
                self.write_preference(db, &key, None, target)
            }
            Command::MoveTasks { ids, after, before } => self.move_tasks(db, ids, after, before),
            other => self.dispatch_patch_only(db, other),
        }
    }

    /// The commands of the entities written only by `Patch` on the
    /// vault-meta stream: saved views, places and shifts. Split out of
    /// [`Self::dispatch`] only to keep that table within the lint's bound.
    fn dispatch_patch_only(&self, db: &mut Db, cmd: Command) -> Result<CommandResult, EngineError> {
        match cmd {
            Command::CreateSavedView(d) => self.create_saved_view(db, &d),
            Command::UpdateSavedView { id, patch } => self.update_saved_view(db, id, &patch),
            Command::DeleteSavedView(id) => self.delete_saved_view(db, id),
            Command::CreatePlace(d) => self.create_place(db, &d),
            Command::UpdatePlace { id, patch } => self.update_place(db, id, &patch),
            Command::DeletePlace(id) => self.delete_place(db, id),
            Command::CreateShift(d) => self.create_shift(db, &d),
            Command::UpdateShift { id, patch } => self.update_shift(db, id, &patch),
            Command::EndShift { id, at } => self.end_shift(db, id, at),
            Command::DeleteShift(id) => self.delete_shift(db, id),
            // `dispatch` hands over only the commands above.
            _ => Err(EngineError::Invalid(
                "a command reached the patch-only dispatch".into(),
            )),
        }
    }

    /// Run a read query against the materialized tables.
    ///
    /// # Errors
    /// [`EngineError::Invalid`] for [`Query::SyncStatus`], always: `Core`
    /// serves it from the live sync state, and the engine never does.
    /// [`EngineError::NotFound`] for a query naming an entity or saved view
    /// this replica does not hold, and storage and CBOR failures from the
    /// read.
    #[allow(
        clippy::too_many_lines,
        reason = "one arm for each query, and nothing but the call it makes"
    )]
    pub fn query(&self, db: &Db, q: Query) -> Result<QueryResult, EngineError> {
        match q {
            Query::Today { now_ms, contexts } => self.query_today(db, now_ms, &contexts),
            Query::Inbox => self.query_inbox(db),
            Query::StreamTasks(s) => self.query_stream_tasks(db, &s),
            Query::ContextTasks(c) => self.query_context_tasks(db, &c),
            Query::EntityById(r) => self.query_entity(db, r),
            Query::DeviceList => self.query_device_list(db),
            Query::IdentityStatus => self.query_identity_status(db),
            Query::StreamList => Self::query_stream_list(db),
            Query::Contexts => Self::query_contexts(db),
            Query::Routines => self.query_routines(db),
            Query::Actionable { stream, limit } => Self::query_actionable(db, stream, limit),
            Query::FocusPlan {
                stream,
                energy,
                length,
                limit,
            } => self.query_focus_plan(db, stream, energy.as_ref(), length, limit),
            Query::TaskFocusSessions { task, limit } => {
                self.query_task_focus_sessions(db, task, limit)
            }
            Query::RunningFocusSessions => self.query_running_focus_sessions(db),
            Query::FocusStats {
                stream,
                since_ms,
                now_ms,
            } => Self::query_focus_stats(db, stream, since_ms, now_ms),
            Query::UnblockCascade(task) => Self::query_unblock_cascade(db, task),
            Query::WeeklyReview {
                week_start_ms,
                now_ms,
            } => self.query_weekly_review(db, week_start_ms, now_ms),
            Query::DailyReview { since_ms, now_ms } => {
                self.query_daily_review(db, since_ms, now_ms)
            }
            Query::StreamTrends { weeks, now_ms } => self.query_stream_trends(db, weeks, now_ms),
            Query::ActivityTimeline { entity, limit } => {
                self.query_activity_timeline(db, entity, limit)
            }
            Query::ReviewHistory { limit } => Self::query_review_history(db, limit),
            Query::ExportStats {
                dataset,
                format,
                weeks,
                now_ms,
            } => self.query_export(db, dataset, format, weeks, now_ms),
            Query::TaskAttachments(task) => Self::query_task_attachments(db, task),
            Query::AttachmentCounts => Self::query_attachment_counts(db),
            Query::MorningSummary { now_ms } => self.query_morning_summary(db, now_ms),
            Query::EndOfDayPlan { now_ms } => self.query_end_of_day_plan(db, now_ms),
            Query::Upcoming {
                now_ms,
                span_days,
                contexts,
            } => self.query_upcoming(db, now_ms, span_days, &contexts),
            Query::DayBlocks { day_ms } => self.query_day_blocks(db, day_ms),
            Query::WeekBlocks { week_ms } => self.query_week_blocks(db, week_ms),
            Query::Search {
                text,
                limit,
                prefix,
            } => self.query_search(db, &text, limit, prefix),
            Query::SearchGrouped {
                text,
                now_ms,
                prefix,
                per_group,
            } => self.query_search_grouped(db, &text, now_ms, prefix, per_group),
            Query::ParkedOpsSummary => Self::query_parked_ops_summary(db),
            Query::Preferences => self.query_preferences(db).map(QueryResult::Preferences),
            Query::DaySchedule { at_ms } => self.query_day_schedule(db, at_ms),
            Query::TodayView { now_ms, contexts } => self.query_today_view(db, now_ms, &contexts),
            Query::DayToPlan { now_ms } => self.query_day_to_plan(db, now_ms),
            Query::Lateness { ids } => self.query_lateness(db, &ids),
            Query::Triage => self.query_triage(db),
            Query::Blocked => Self::query_blocked(db),
            Query::Blockers(task) => Self::query_blockers(db, task),
            Query::BlockerChoices { task, text, limit } => {
                self.query_blocker_choices(db, task, &text, limit)
            }
            Query::LapsedOccurrences { now_ms } => self.query_lapsed_occurrences(db, now_ms),
            Query::Unplanned { limit, contexts } => Self::query_unplanned(db, limit, &contexts),
            Query::Conflicts {
                entity,
                include_quiet,
            } => Self::query_conflicts(db, entity, include_quiet),
            Query::SavedViews => Self::query_saved_views(db),
            Query::SavedView(id) => self.evaluate_saved_view(db, id),
            Query::Places => Self::query_places(db),
            Query::Shifts => Self::query_shifts(db),
            Query::ActiveShift => self.query_active_shift(db),
            Query::AwaySummary(id) => self.query_away_summary(db, id),
            // Sync status is owned by `Core` (it reads the live `SyncShared` and
            // the DB outbox count); the engine never serves it.
            Query::SyncStatus => Err(EngineError::Invalid(
                "SyncStatus is served by Core, not the Engine".into(),
            )),
        }
    }
}
