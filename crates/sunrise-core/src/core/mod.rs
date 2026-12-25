//! `Core` — the user-facing facade.
//!
//! Surface: `open` → returns `Core` once the vault lock + DB are ready;
//! `submit` / `query` route to the storage + CRDT layers; `changes` /
//! `sync_status` return broadcast streams; `close` runs graceful shutdown.
//!
//! Implementation depth: the public API is wired and the lifecycle is
//! correct. The actual command-application engine that translates a
//! [`crate::Command`] into op envelopes + CRDT mutations + storage rows
//! lives behind a small `Engine` trait that subsequent phases populate
//! (sync wire layer, server). This crate alone proves out the lifecycle,
//! single-writer guarantee, and shape of the API.

use crate::bytes::to16;
use crate::commands::{Command, CommandResult};
use crate::config::CoreConfig;
use crate::engine::{Engine, EngineError};
use crate::events::{DomainEvent, SyncStatus};
use crate::keychain::{Keychain, KeychainError};
use crate::queries::{Query, QueryResult};
use crate::sync_driver::{self, SyncShared, TokenSource, TransportFactory};
use crate::unlock::{IdentitySeed, Unlock};
use crate::vault_lock::{VaultLock, VaultLockError};
use parking_lot::Mutex;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use sunrise_storage::{Db, DbError, MigrationStamp};
use sunrise_wire_protocol::{CursorEntry, SubscribeEntry};
use thiserror::Error;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;

/// One outbox op ready to send: `(op_id, sealed envelope bytes)`.
type OutboxOp = ([u8; 16], Vec<u8>);

/// Outbox ops grouped under one stream: `(stream_id, ops)`.
type OutboxGroup = ([u8; 16], Vec<OutboxOp>);

/// Errors produced by [`Core`].
#[derive(Debug, Error)]
pub enum CoreError {
    /// Vault lock contention.
    #[error(transparent)]
    VaultLock(#[from] VaultLockError),
    /// Underlying DB error.
    #[error(transparent)]
    Db(#[from] DbError),
    /// Engine command/query error.
    #[error(transparent)]
    Engine(#[from] EngineError),
    /// Device keychain load/create error.
    #[error(transparent)]
    Keychain(#[from] KeychainError),
    /// Local sync bookkeeping (outbox / cursors) error.
    #[error(transparent)]
    SyncLocal(#[from] sunrise_storage::SyncLocalError),
    /// Op-log access error.
    #[error(transparent)]
    OpLog(#[from] sunrise_storage::OpLogError),
    /// Direct SQLite error from a driver-support read.
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// The attachment blob store could not be read or written.
    #[error(transparent)]
    BlobStore(#[from] sunrise_storage::BlobStoreError),
    /// Closed Core handed a request.
    #[error("core is closed")]
    Closed,
    /// A write was asked of a read-only view of a snapshot
    /// ([`Core::open_snapshot`]). Nothing was changed.
    #[error("snapshot {id} is open read-only; it cannot be changed")]
    ReadOnlySnapshot {
        /// The snapshot's id.
        id: String,
    },
    /// [`Core::on_time_zone_changed`] was handed a zone name the bundled
    /// tzdb does not resolve. The reader's zone is left as it was
    /// (`docs/11-adr/0066-times-survive-travel.md` §3).
    #[error("time zone: unknown zone {zone:?}")]
    UnknownTimeZone {
        /// The name, as reported.
        zone: String,
    },
}

impl CoreError {
    /// The storage error inside, whether the vault returned it directly or
    /// through the engine: what a client reads to tell a damaged vault, a
    /// failed migration or a copy that could not be written from the rest
    /// (`DbError::as_error_code`).
    #[must_use]
    pub const fn db_error(&self) -> Option<&DbError> {
        match self {
            Self::Db(e) | Self::Engine(EngineError::Storage(e)) => Some(e),
            _ => None,
        }
    }
}

/// User-facing handle to the local vault.
pub struct Core {
    cfg: CoreConfig,
    /// The connection searches run on, so one never holds `db`
    /// (`search_reader.rs`). Declared before `db` and so closed before it:
    /// the last connection closed folds the `-wal` back into the vault, and a
    /// read-only one cannot.
    search_reader: Mutex<search_reader::SearchReader>,
    db: Mutex<Db>,
    /// `None` only on a snapshot's read-only view, which locks nothing.
    _vault_lock: Option<VaultLock>,
    /// The snapshot this core is a read-only view of
    /// ([`Core::open_snapshot`]); `None` for the vault itself.
    read_only: Option<sunrise_storage::Snapshot>,
    /// When the newest daily snapshot was taken, read from `snapshots/` on
    /// first use, so the sync driver's tick does not list the directory.
    last_daily_snapshot_ms: Mutex<Option<u64>>,
    engine: Engine,
    changes_tx: broadcast::Sender<DomainEvent>,
    sync_tx: broadcast::Sender<SyncStatus>,
    /// Live sync state, shared with the driver task. Present even in offline
    /// mode (state stays `Disconnected`); the driver, when started, owns it.
    sync_shared: Arc<SyncShared>,
    /// The bearer this vault's sync sessions present.
    ///
    /// Owned by `Core`, not read back out of `cfg.sync` on demand. That
    /// distinction is the whole point: a caller that configures sync *after*
    /// open — every UniFFI caller does, via `start_sync(url, bearer, device)`
    /// — has no `cfg.sync` to hold a credential, and a handle minted per call is a
    /// different cell every time, so a renewal written through one is invisible
    /// to the driver holding another.
    sync_credential: TokenSource,
    /// The spawned driver task, if [`Core::start_sync`] has run. Aborted on
    /// `close`/drop so the task never leaks.
    sync_handle: Mutex<Option<JoinHandle<()>>>,
    /// The periodic routine-materialization task, if
    /// [`Core::start_routine_timer`] has run. Aborted alongside the driver.
    routine_handle: Mutex<Option<JoinHandle<()>>>,
    /// The live half of on-demand attachment fetches: which downloads have been
    /// cancelled, and who is waiting to hear how one ended.
    ///
    /// On `Core` rather than on `SyncShared` because a fetch request outlives
    /// any one session — that is the reason it is a table at all — while
    /// `SyncShared` is scoped to the driver's own connection state.
    blob_fetch: Arc<crate::blob_fetch::BlobFetchSignals>,
    /// The network class the client last reported and the blobs open
    /// previews hold, which the attachment cache and the fetch drain read.
    cache: crate::blob_cache::CacheSignals,
    /// What [`Core::compact_op_log`] may fold (ADR-0059). Set by
    /// [`Core::set_compaction_policy`]; the design of record's numbers until
    /// then.
    compaction_policy: Mutex<crate::engine::CompactionPolicy>,
    /// When the sync driver's tick last ran compaction, so it runs at most
    /// once per [`COMPACT_EVERY_MS`] rather than on every tick.
    last_compaction_ms: Mutex<Option<u64>>,
    /// The snapshot record this process last saw pinned on the relay for each
    /// stream, by its blob id (ADR-0068), so a record is uploaded once rather
    /// than on every tick. Memory only: after a restart the first publish
    /// asks the relay what it pins before uploading anything.
    published_snapshots: Mutex<std::collections::HashMap<[u8; 16], [u8; 16]>>,
    /// The manifest digest of the key bundle this process last saw the relay
    /// hold at least as much as (ADR-0069). Memory only, as
    /// `published_snapshots` is.
    published_key_bundle: Mutex<Option<[u8; 32]>>,
    /// The BLAKE3 digest of the identity chain record this process last saw
    /// the relay hold (ADR-0070). Memory only, as `published_key_bundle` is.
    published_identity_chain: Mutex<Option<[u8; 32]>>,
    /// Whether this process opened the vault from a recovery code
    /// (`Unlock::RecoveryCode`). Such a vault asks for the account's key
    /// bundle before its first replay (ADR-0070 §4).
    restored_from_code: bool,
    /// The clock the engine reads, holding the zone a client last reported
    /// through [`Core::on_time_zone_changed`].
    reader_clock: Arc<crate::config::ReportedZoneClock>,
    /// Whether the OS last said the user is inside each monitored Place's
    /// region (ADR-0051 §3). Memory only, and never written anywhere: it is
    /// empty at every open and rebuilt from the OS's region state, and
    /// emptied again at shutdown. See [`Core::on_place_presence`].
    place_presence: Mutex<sunrise_domain::Presence>,
    /// The planner's most recent previews, by diff id, for
    /// [`Core::plan_commit`] (`docs/08-features/planner.md` §Core seam).
    /// Memory only: emptied at shutdown, so a reopened vault answers
    /// `PLAN_UNKNOWN` and the client previews again.
    plans: Mutex<planner::PlanCache>,
    /// The replica of each shared Stream this account reads, by
    /// `(granter_identity_id, stream_id)`, opened on first use
    /// (`shared_replica.rs`, ADR-0076 §3). Locked after `db`, never before.
    shared_replicas: Mutex<shared_replica::Replicas>,
    closed: Mutex<bool>,
}

/// How often the sync driver's anti-entropy tick runs op-log compaction: once
/// a day, the cadence the compactor rewrites its snapshots at.
pub(crate) const COMPACT_EVERY_MS: u64 = 24 * 60 * 60 * 1000;

impl std::fmt::Debug for Core {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Core")
            .field("cfg", &self.cfg)
            .finish_non_exhaustive()
    }
}

impl Core {
    /// Open (or create) the vault at `cfg.vault_dir` keyed by `unlock`.
    ///
    /// Acquires the OS-level vault lock; if another process holds it, returns
    /// `VaultLock(AlreadyHeld { holder_pid, holder_started_at })`.
    pub async fn open(cfg: CoreConfig, unlock: Unlock) -> Result<Self, CoreError> {
        Ok(Self::open_as(cfg, unlock, OpenMode::Ordinary).await?.0)
    }

    /// The open behind [`Self::open`] and [`Self::open_repairing`], and what
    /// a repair's rebuild did.
    // One open, in order: it initialises every field of `Core`, one line each.
    #[allow(clippy::too_many_lines)]
    pub(crate) async fn open_as(
        cfg: CoreConfig,
        unlock: Unlock,
        mode: OpenMode,
    ) -> Result<(Self, Option<crate::engine::RebuildReport>), CoreError> {
        let pid = holder_pid();
        let started_at = format_iso8601(cfg.clock.now_ms());
        let lock = VaultLock::acquire(&cfg.vault_dir, pid, &started_at)?;
        let (vault_root, identity_seed) = unlock.into_parts();
        let restored_from_code = matches!(identity_seed, IdentitySeed::Recovered(_));
        let db_path = cfg.vault_dir.join("vault.db");
        let stamp = MigrationStamp {
            commit: &cfg.build_commit,
            now_ms: cfg.clock.now_ms(),
        };
        let mut db = match mode {
            OpenMode::Ordinary => Db::open_vault(&db_path, &vault_root, stamp)?,
            OpenMode::Repair => Db::open_vault_for_repair(&db_path, &vault_root, stamp)?,
        };
        let created = db.created_by_this_open();
        let (changes_tx, _) = broadcast::channel(256);
        let (sync_tx, _) = broadcast::channel(64);
        // Load-or-create the persistent device identity. The keychain takes
        // ownership of the vault root (Core no longer keeps a copy) and supplies
        // the device id + signing key used to seal every op envelope.
        let keychain = Arc::new(Keychain::open_named(
            &mut db,
            vault_root,
            cfg.clock.as_ref(),
            cfg.rng.as_ref(),
            &identity_seed,
            cfg.device_nickname.as_deref(),
        )?);
        // The engine reads the reader's zone through the zone a client last
        // reported, ahead of the injected clock's own (time.md §7).
        let reader_clock = Arc::new(crate::config::ReportedZoneClock::new(cfg.clock.clone()));
        let engine = Engine::new(
            reader_clock.clone(),
            cfg.hlc.clone(),
            cfg.rng.clone(),
            keychain,
        );
        // Announce this device to the account, once per vault. Before ADR-0024
        // each side had to be handed the other's cert by hand
        // (`Command::TrustDevice`), which accepted any self-signed cert and so
        // could not distinguish a sibling from a stranger. The cert is now
        // identity-signed and published as an op, so a device that pairs is
        // known to every replica the moment its first ops arrive.
        // Restore the causal clock before anything stamps an op. `Core::open`
        // is where a vault meets a fresh `MonotonicHlc`, so it is where the
        // clock's durable half has to come back; `Engine::prime_hlc` says what
        // goes wrong when it does not.
        engine.prime_hlc(&db)?;
        // Before anything below can sign an op at a position the file a
        // restore replaced had already used (ADR-0079).
        let restored = vault_snapshot::Restored::begin(&engine, &mut db, &db_path)?;
        // The account's base epochs are an invariant of a vault, not a fact
        // about pairing. They used to be minted by the pairing export,
        // because that is where their absence was first noticed: a payload is
        // built from the keys this device *holds*, and a vault that had never
        // been written to held none. Minting them there made opening a pairing
        // screen a durable write — `key_envelope` ops in the log, rows in the
        // outbox, fanned out to every other device — for a user who might
        // cancel. Doing it here instead makes the export a read again, and,
        // because `Engine::ensure_base_epochs` is idempotent, repairs a vault
        // created before this moved without a migration.
        //
        // It runs *before* `publish_device_cert`, which seals its op under the
        // vault-meta epoch and would otherwise be the thing that mints it. A
        // device arriving by pairing has already imported the account's epochs
        // in `Keychain::open` above, so this finds them and mints nothing.
        engine.ensure_base_epochs(&mut db)?;
        // Rebuild the projection from the op log when it was folded by
        // another version of the fold, or never: the first open after
        // migration 0039, which adds the version DAG's tables empty, and the
        // first open of a build whose fold differs (ADR-0065 §7,
        // `migrations.md` §Migration rigor rule 4). Before anything below
        // reads the projection or folds an op into it: a parked op's replay
        // and routine materialization both do.
        //
        // One transaction, synchronously, here: a vault shows the projection
        // it had or the rebuilt one, never a mix, and nothing is reachable
        // until the open returns. Its progress is logged. A rebuild that
        // fails is rolled back, so the vault opens on the projection it had,
        // and the next open tries again: an op the rebuild cannot read is
        // damage to report, not a reason to refuse the vault.
        //
        // Under a copy of the vault taken first (rule 4's "under a rule-2
        // backup"), or the one this open took before migrating: a copy that
        // cannot be written skips the rebuild like any other failure.
        //
        // A repair rebuilds whatever the fold, and its rebuild and the check
        // after it are the open: a vault they cannot mend is not opened.
        let repaired = match mode {
            OpenMode::Ordinary => {
                if let Err(e) = engine.rebuild_if_stale(&mut db) {
                    tracing::warn!(
                        ev = "core.rebuild.on_open_failed",
                        cause = %e,
                        "the projection could not be rebuilt at open; the vault opens on the one it had"
                    );
                }
                None
            }
            OpenMode::Repair => Some(repair::rebuild_and_check(&engine, &mut db)?),
        };
        // Write both search indexes from the entity rows when the vault has
        // no record of them in this build's layout: the first open after
        // migration 0040 (ADR-0052). After the projection rebuild, which
        // writes the rows they are built from. A re-index for a change of
        // content language is not this: it runs in the background, through
        // `Core::reindex_search`. A failure is logged and retried at the next
        // open; search answers from what the indexes hold meanwhile.
        if let Err(e) = engine.ensure_search_index(&mut db) {
            tracing::warn!(
                ev = "core.search.index_failed",
                cause = %e,
                "the search indexes could not be written at open; the next open tries again"
            );
        }
        // Replay what an earlier build parked because it did not know the
        // op's kind (issue #320, ADR-0045 §4). This is the upgrade the parking
        // was waiting for, and nothing else would bring those ops back: they
        // advanced the sync cursor, so the relay will not send them again.
        //
        // After `prime_hlc`, because a released op goes through the clock gate
        // like any delivery. Before `recompute_identity_head`, because a parked
        // op can be an identity transition, and the head it moves is the one
        // `publish_device_cert` below announces under. No subscriber exists
        // yet, so the events it returns have nobody to reach; every screen
        // reads the vault fresh after open.
        //
        // It cannot fail the open. A parked op whose replay fails in storage is
        // logged and left for the next open, so a fault that recurs on every
        // try costs one retry per open and never locks the vault.
        let _ = engine.replay_parked_ops(&mut db);
        // Then what the file a restore replaced holds and this one does not.
        restored.finish(&engine, &mut db, &db_path);
        // Between `ensure_base_epochs` and `publish_device_cert`, and in that
        // order for two reasons.
        //
        // After `ensure_base_epochs`, because adopting a successor identity
        // re-issues this device's cert and writes it into `local_identity`, and
        // it does that inside a transaction that must not be the one that mints
        // the vault-meta stream's first key.
        //
        // Before `publish_device_cert`, because that publishes whatever cert
        // the keychain currently holds. A device that applied a transition in a
        // previous session and was shut down before it could publish would
        // otherwise announce a cert under the identity the account has retired
        // — and every peer would record it as a non-member, which is the exact
        // outcome the fix reserves for a device that was actually excluded.
        //
        // Ordinarily a no-op: it returns immediately when this device already
        // signs under the chain head, which is every open but the first after a
        // rotation it did not itself emit.
        db.with_tx(|tx| engine.recompute_identity_head(tx))?;
        engine.publish_device_cert(&mut db)?;
        // Tell the account what this build supports, once per change of
        // build (ADR-0045 §7). After `publish_device_cert`, so a peer that
        // learns this device from its cert can attribute the op.
        engine.advertise_features(&mut db)?;
        // Generation timing (recurrence-engine.md): materialize routines on
        // every app launch, using the injected clock so this stays deterministic.
        //
        // A vault that requires a feature this build lacks may lock the tasks
        // it would write (ADR-0045 §8). That is the read-only state working,
        // not a failed open: the vault opens, reads and syncs, and the routine
        // occurrences are left to a build that can write them.
        match engine.apply(
            &mut db,
            Command::MaterializeRoutines {
                now_ms: cfg.clock.now_ms(),
            },
        ) {
            Ok(_) | Err(EngineError::FeatureMissing { .. }) => {}
            Err(e) => return Err(e.into()),
        }
        let initial_pending = sunrise_storage::Outbox::pending_count(&db).unwrap_or(0);
        let sync_shared = SyncShared::new(sync_tx.clone(), initial_pending);
        let sync_credential = cfg
            .sync
            .as_ref()
            .map_or_else(TokenSource::empty, |s| s.credential.clone());
        let core = Self {
            cfg,
            search_reader: Mutex::default(),
            db: Mutex::new(db),
            _vault_lock: Some(lock),
            read_only: None,
            last_daily_snapshot_ms: Mutex::new(None),
            engine,
            changes_tx,
            sync_tx,
            sync_shared,
            sync_credential,
            sync_handle: Mutex::new(None),
            routine_handle: Mutex::new(None),
            blob_fetch: Arc::new(crate::blob_fetch::BlobFetchSignals::new()),
            cache: crate::blob_cache::CacheSignals::default(),
            compaction_policy: Mutex::new(crate::engine::CompactionPolicy::default()),
            last_compaction_ms: Mutex::new(None),
            published_snapshots: Mutex::new(std::collections::HashMap::new()),
            published_key_bundle: Mutex::new(None),
            published_identity_chain: Mutex::new(None),
            restored_from_code,
            reader_clock,
            place_presence: Mutex::new(sunrise_domain::Presence::new()),
            plans: Mutex::new(planner::PlanCache::default()),
            shared_replicas: Mutex::new(std::collections::HashMap::new()),
            closed: Mutex::new(false),
        };
        // ADR-0053 §5: eviction runs at launch. A cache over its limit is not
        // a reason to refuse to open the vault, so a failure here is logged
        // and the open goes on.
        if let Err(e) = core.enforce_attachment_cache() {
            tracing::warn!(
                ev = "core.attachment.cache_enforce_failed",
                cause = %e,
                "the attachment cache could not be brought under its limit at launch"
            );
        }
        core.record_open_in_card(created);
        // The daily snapshot, if one is due (`docs/04-storage/snapshots.md`).
        // Last, so it holds what this open wrote. It cannot fail the open.
        core.snapshot_if_due();
        Ok((core, repaired))
    }

    /// The one core entry point for a time-zone change
    /// (`docs/10-cross-cutting/time.md` §7).
    ///
    /// A client calls it when the OS reports a new zone
    /// (`NSSystemTimeZoneDidChange` on Apple platforms) and on every
    /// foreground, with the IANA name the OS gives it. From then on `zone` is
    /// the reader's zone every query resolves in. Nothing stored changes: a
    /// zone change is not an edit, so no op is written. When the zone did
    /// change, [`DomainEvent::TimeZoneChanged`] tells every subscriber to read
    /// its views again, and the result says how many open tasks moved and
    /// whether the user asked to be notified.
    ///
    /// # Errors
    ///
    /// [`CoreError::UnknownTimeZone`] for a name the tzdb does not know; the
    /// reader's zone is then left as it was, and is never replaced by UTC
    /// (`docs/11-adr/0066-times-survive-travel.md` §3). [`CoreError::Closed`]
    /// after close.
    pub fn on_time_zone_changed(
        &self,
        zone: &str,
    ) -> Result<crate::commands::TimeZoneChange, CoreError> {
        self.ensure_open()?;
        let Ok(to) = jiff::tz::TimeZone::get(zone) else {
            return Err(CoreError::UnknownTimeZone {
                zone: zone.to_string(),
            });
        };
        // The zone reads were in. When the name the clock last gave does not
        // resolve, that is the last zone that did, never UTC by default.
        let reading_in = self.engine.device_zone();
        let previous = self.reader_clock.report(zone);
        let from = jiff::tz::TimeZone::get(&previous).unwrap_or(reading_in);
        let now_ms = self.now_ms();
        let around =
            sunrise_domain::time::timestamp_at_ms(i64::try_from(now_ms).unwrap_or(i64::MAX))
                .unwrap_or(jiff::Timestamp::UNIX_EPOCH);
        // The zones, not their names: an alias, or UTC under another
        // spelling, resolves every time the same way, so nothing moved.
        let changed = !sunrise_domain::time::same_zone(&from, &to, around);
        if changed {
            // Published as soon as the new zone is the reader's, before the
            // impact read: views must re-read even when that read fails,
            // because the next report of this zone answers `changed: false`.
            // Nobody listening is not an error.
            let _ = self.changes_tx.send(DomainEvent::TimeZoneChanged {
                zone: zone.to_string(),
            });
        }
        let (affected_tasks, notify, hard_violations) = if changed {
            let db = self.db.lock();
            let (affected, notify) = self.engine.time_zone_impact(&db, &from, &to, now_ms)?;
            let hard = self.engine.hard_constraint_violations(&db, &to)?;
            (affected, notify, hard)
        } else {
            (0, false, Vec::new())
        };
        Ok(crate::commands::TimeZoneChange {
            previous,
            zone: zone.to_string(),
            changed,
            affected_tasks,
            notify,
            hard_violations,
        })
    }

    /// Submit a mutating command.
    ///
    /// Routes through the [`Engine`]: validates input, derives a fresh op-id,
    /// CBOR-encodes the inner-op, writes the materialized state row + op-log
    /// entry in a single `BEGIN IMMEDIATE` transaction, and emits a
    /// `DomainEvent` on `changes()`.
    pub async fn submit(&self, cmd: Command) -> Result<CommandResult, CoreError> {
        self.ensure_open()?;
        self.ensure_writable()?;
        let res = {
            let mut db = self.db.lock();
            self.engine.apply(&mut db, cmd.clone())?
        };
        // A deleted place is unknown from now on (`docs/02-domain/places.md`
        // §Deletion): what the OS last said about it is dropped.
        if let Command::DeletePlace(id) = &cmd {
            if let Some(place) = sunrise_domain::PlaceId::from_ref(*id) {
                self.forget_place_presence(place);
            }
        }
        // Best-effort change publish; receivers are bounded broadcast channels
        // and dropped subscribers are accepted.
        for event in published::published(&cmd, &res) {
            let _ = self.changes_tx.send(event);
        }
        // Wake the sync driver (if running) so the new outbox row drains
        // immediately rather than waiting for the next inbound frame.
        if self.sync_shared.is_active() {
            self.sync_shared.poke_submit();
        }
        Ok(res)
    }

    /// Apply a remote op envelope (the receive half of sync).
    ///
    /// Locks the vault, applies the op via [`Engine::apply_remote_all`]
    /// (idempotent, merged field by field), and broadcasts every resulting
    /// [`DomainEvent`] on `changes()`. Returns `Ok(None)` for an idempotent
    /// re-receive. The sync driver calls this for every inbound envelope.
    ///
    /// One envelope can produce several events: a `key_envelope` op is silent
    /// in itself, but the key it carries releases every op that had been parked
    /// waiting for it, and each of those materializes now. All of them are
    /// broadcast; the first is returned, because the driver only needs to know
    /// *whether* something landed and what kind it was.
    pub async fn apply_remote(
        &self,
        envelope_bytes: &[u8],
    ) -> Result<Option<DomainEvent>, CoreError> {
        Ok(self
            .apply_remote_all(envelope_bytes)
            .await?
            .into_iter()
            .next())
    }

    /// [`Self::apply_remote`], handing back every event rather than the first.
    ///
    /// The sync driver needs all of them: a `Created` event naming a Stream is
    /// what makes it subscribe to that Stream's channel, and after ADR-0024
    /// such an event can arrive as the *second* thing one envelope produced —
    /// a `key_envelope` op releasing a parked `stream.create`. A driver reading
    /// only the first would never subscribe, and the Stream's tasks would never
    /// arrive.
    pub(crate) async fn apply_remote_all(
        &self,
        envelope_bytes: &[u8],
    ) -> Result<Vec<DomainEvent>, CoreError> {
        self.ensure_open()?;
        self.ensure_writable()?;
        let (events, pending) = {
            let mut db = self.db.lock();
            let events = self.engine.apply_remote_all(&mut db, envelope_bytes)?;
            // Read under the same lock the apply ran in, so the count cannot
            // miss a row this apply just wrote.
            let pending = sunrise_storage::Outbox::pending_count(&db).unwrap_or(0);
            (events, pending)
        };
        for ev in &events {
            let _ = self.changes_tx.send(ev.clone());
        }
        // Applying a *remote* op can leave *local* outbox rows behind: a
        // `device_cert` arriving makes this device seal the Stream keys it
        // holds to the newly certified one (`Engine::backfill_key_envelopes`).
        //
        // The driver only ever learned about new outbox rows from
        // `Self::submit`, so those rows sat there un-sent — and because
        // `maybe_live` will not leave `CatchingUp` while the outbox is
        // non-empty, a device that back-filled during catch-up never reached
        // `Live` at all. The wake belongs to "the outbox grew", not to "the
        // user did something", which is why it is here rather than only in
        // `submit`.
        if pending > 0 && self.sync_shared.is_active() {
            self.sync_shared.poke_submit();
        }
        Ok(events)
    }

    /// The features this vault requires that this build does not have, each
    /// with what it locks (ADR-0045 §8). Empty is the ordinary case.
    ///
    /// A client shows "Update Sunrise to edit" while this is non-empty and
    /// disables the edit actions on each feature's scope. A command on a
    /// locked scope is refused with [`EngineError::FeatureMissing`] whether
    /// or not the client asked first. Re-read it on any change event: the
    /// `VaultRequires` op that locks a scope is reported as an update to the
    /// vault-meta stream.
    pub fn missing_features(&self) -> Result<Vec<crate::feature::MissingFeature>, CoreError> {
        self.ensure_open()?;
        let db = self.db.lock();
        Ok(self.engine.missing_features(&db)?)
    }

    /// Make the vault require `core.field_ops` (ADR-0065 §7), from which
    /// every command on every device writes `Patch` and nothing else. Returns
    /// the ids this added: empty when the vault already required it.
    ///
    /// A command does this by itself, before its first write, once every
    /// paired device has advertised the feature. This is the path for the
    /// rest: unless `confirmed`, it refuses with
    /// [`EngineError::FeatureUnsupportedByDevices`] naming the devices that
    /// have not said they support it; the client asks the user ("Your iPhone
    /// needs an update first: it will be read-only until it is updated") and
    /// retries with `confirmed`. Those devices keep syncing and reading, and
    /// refuse to edit (ADR-0045 §8).
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; the refusal above; storage.
    pub fn enable_field_ops(&self, confirmed: bool) -> Result<Vec<String>, CoreError> {
        self.ensure_open()?;
        let added = {
            let mut db = self.db.lock();
            self.engine.require_features(
                &mut db,
                &[crate::feature::FIELD_OPS_FEATURE],
                confirmed,
            )?
        };
        if !added.is_empty() && self.sync_shared.is_active() {
            self.sync_shared.poke_submit();
        }
        Ok(added)
    }

    /// The other non-revoked devices of the vault whose newest
    /// `DeviceFeatures` does not list feature `id`, including every device
    /// that never advertised one, sorted.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; storage.
    pub fn devices_lacking_feature(&self, id: &str) -> Result<Vec<[u8; 16]>, CoreError> {
        self.ensure_open()?;
        let db = self.db.lock();
        Ok(self
            .engine
            .devices_lacking(db.conn(), id)
            .map_err(crate::EngineError::from)?)
    }

    /// What `Query::ReminderIntents` schedules, and the candidates it could
    /// not because their time has no instant for this reader, each with the
    /// reason (`docs/11-adr/0066-times-survive-travel.md` §3).
    ///
    /// # Errors
    ///
    /// [`CoreError::Closed`] after close, or the failed read.
    pub fn reminder_plan(
        &self,
        now_ms: u64,
        horizon_ms: u64,
        settings: &sunrise_domain::ReminderSettings,
    ) -> Result<sunrise_domain::ReminderPlan, CoreError> {
        self.ensure_open()?;
        let db = self.db.lock();
        Ok(self
            .engine
            .reminder_plan(&db, now_ms, horizon_ms, settings)?)
    }

    /// Whether the reader's zone is a stand-in: no zone the tzdb resolves has
    /// been reported or read since open, so times resolve in UTC
    /// (`docs/11-adr/0066-times-survive-travel.md` §3). A client that sees
    /// it reports the OS zone through [`Core::on_time_zone_changed`].
    #[must_use]
    pub fn zone_unknown(&self) -> bool {
        self.engine.zone_unknown()
    }

    /// The zone every query reads in: the one the clock last reported that
    /// the tzdb resolves, or UTC while [`Core::zone_unknown`] says so
    /// (`docs/11-adr/0066-times-survive-travel.md` §3).
    ///
    /// For client logic that renders what a query returned — a reminder's
    /// "due 06:30", the split between yesterday and today — so it reads in
    /// the zone the query did rather than asking the host a second time.
    #[must_use]
    pub fn reader_zone(&self) -> jiff::tz::TimeZone {
        self.engine.device_zone()
    }

    /// Every live record, for the full export (`crate::export`, issue #350).
    ///
    /// One read under one lock, so the records are one consistent state of
    /// the vault. Reads only.
    ///
    /// # Errors
    ///
    /// [`CoreError::Closed`] after close, and a storage read error.
    pub fn export_records(&self) -> Result<crate::export::VaultRecords, CoreError> {
        self.ensure_open()?;
        let db = self.db.lock();
        Ok(self.engine.export_records(&db)?)
    }

    /// The vault's migration history, oldest first: which build ran each
    /// migration and when (`Db::migration_history`). For diagnostics; it
    /// holds versions, times and commits, never content.
    ///
    /// # Errors
    ///
    /// [`CoreError::Closed`] after close, and a storage read error.
    pub fn migration_history(&self) -> Result<Vec<crate::MigrationRecord>, CoreError> {
        self.ensure_open()?;
        Ok(self.db.lock().migration_history()?)
    }

    /// Run a read query.
    ///
    /// A search, and a saved view, which may be one, runs on a connection of
    /// its own, so a write never waits for it (`search_reader.rs`).
    pub async fn query(&self, q: Query) -> Result<QueryResult, CoreError> {
        self.ensure_open()?;
        if matches!(q, Query::SyncStatus) {
            // Outbox depth is DB truth (accurate offline and online); the live
            // session fields come from the driver's `SyncShared`.
            let outbox_pending = {
                let db = self.db.lock();
                let n = sunrise_storage::Outbox::pending_count(&db).unwrap_or(0);
                u32::try_from(n).unwrap_or(u32::MAX)
            };
            let (state, last_sync_ms, peer_devices) = self.sync_shared.status_fields();
            let (replay_applied, replay_remaining) = self.sync_shared.replay_fields();
            return Ok(QueryResult::SyncStatus(SyncStatus {
                state,
                outbox_pending,
                peer_devices,
                last_sync_ms,
                replay_applied,
                replay_remaining,
            }));
        }
        if matches!(
            q,
            Query::Search { .. } | Query::SearchGrouped { .. } | Query::SavedView(_)
        ) {
            if let Some(answer) = self.search_apart(&q) {
                return Ok(answer?);
            }
        }
        let db = self.db.lock();
        Ok(self.engine.query(&db, q)?)
    }

    /// Subscribe to domain events.
    #[must_use]
    pub fn changes(&self) -> broadcast::Receiver<DomainEvent> {
        self.changes_tx.subscribe()
    }

    /// Subscribe to sync-status updates.
    #[must_use]
    pub fn sync_status(&self) -> broadcast::Receiver<SyncStatus> {
        self.sync_tx.subscribe()
    }

    /// The wire code the relay refused this vault's latest sync attempt with
    /// (`RATE_LIMITED`, `AUTH_TOKEN_INVALID`, ...), or `None` once a session
    /// has handshaked since, or when nothing was ever refused.
    ///
    /// The driver reconnects after a refusal and reports `Disconnected`, the
    /// same as for a relay it cannot reach; this is what tells the two apart.
    /// An accessor rather than a [`SyncStatus`] field so the status the
    /// bindings carry is unchanged (#1036).
    #[must_use]
    pub fn sync_last_refusal(&self) -> Option<&'static str> {
        self.sync_shared.last_refusal()
    }

    /// The driver's live state: what a `Subscribe` built from this core
    /// records it named, read where a frame for one of those Streams lands.
    pub(crate) fn sync_live(&self) -> &SyncShared {
        &self.sync_shared
    }

    /// Mark the core closed; subsequent submit/query calls fail with
    /// [`CoreError::Closed`]. Signals the sync driver (if running) to stop and
    /// joins it, then drops the vault lock when this `Core` drops.
    pub async fn close(self) -> Result<(), CoreError> {
        self.shutdown().await;
        Ok(())
    }

    /// Whether [`Core::close`] or [`Core::shutdown`] has run on this handle.
    pub(crate) fn is_closed(&self) -> bool {
        *self.closed.lock()
    }

    /// Publish one change that no command or inbound op produced. Nobody
    /// listening is not an error.
    pub(crate) fn publish_change(&self, event: DomainEvent) {
        let _ = self.changes_tx.send(event);
    }

    /// The one closed check. Every public method that reads or writes the
    /// vault's storage starts with it, before it touches anything, so a
    /// closed handle answers [`CoreError::Closed`] and leaves the vault as it
    /// was: no row read, no chunk written, nothing evicted.
    ///
    /// # Errors
    /// [`CoreError::Closed`] once the handle is closed.
    pub(crate) fn ensure_open(&self) -> Result<(), CoreError> {
        if self.is_closed() {
            Err(CoreError::Closed)
        } else {
            Ok(())
        }
    }

    /// Stop the sync driver (if running) and mark this handle closed, **without
    /// consuming** `self`.
    ///
    /// This is the shutdown path for an `Arc<Core>` — the shape
    /// [`Core::start_sync`] requires. While a session is live the driver holds a
    /// transient strong `Arc<Core>` (upgraded from its `Weak` for the duration
    /// of the connection), so neither `Arc::try_unwrap` nor the consuming
    /// [`Core::close`] can run, and a plain drop of the caller's `Arc` cannot
    /// stop the driver. Aborting and joining the driver task here releases that
    /// transient strong reference, so dropping the last external `Arc` then runs
    /// [`Core`]'s `Drop` and releases the vault lock. [`Core::close`] delegates
    /// here. Idempotent.
    pub async fn shutdown(&self) {
        *self.closed.lock() = true;
        self.place_presence.lock().clear();
        self.plans.lock().clear();
        self.shared_replicas.lock().clear();
        *self.search_reader.lock() = search_reader::SearchReader::Unavailable;
        self.sync_shared.request_shutdown();
        let handle = self.sync_handle.lock().take();
        if let Some(h) = handle {
            h.abort();
            let _ = h.await;
        }
        let routine = self.routine_handle.lock().take();
        if let Some(h) = routine {
            h.abort();
            let _ = h.await;
        }
    }
}

/// Driver-support API. These are synchronous DB reads/writes the sync driver
/// calls *between* awaits — the db mutex is locked and released within each
/// method, never held across an `.await`.
impl Core {
    /// Start the client sync driver against `factory`. Idempotent: a second
    /// call while a driver is running is a no-op.
    ///
    /// Must be called from within a tokio runtime (it spawns the driver task)
    /// on an `Arc<Core>` so the task can hold a `Weak<Core>` back-reference —
    /// this keeps [`Core::open`] usable without a runtime for offline / TUI
    /// sync-off cases. The `factory` yields a fresh transport per connection
    /// attempt, presenting the [`crate::CredentialRead`] the driver takes from
    /// [`Core::sync_credential`] for that attempt; `sunrise_sync::SseTransport`
    /// is the production one, an in-process loopback is used in tests.
    pub fn start_sync(self: &Arc<Self>, factory: TransportFactory) -> Result<(), CoreError> {
        self.ensure_writable()?;
        let mut guard = self.sync_handle.lock();
        if guard.is_some() {
            return Ok(());
        }
        self.sync_shared.mark_active();
        let weak = Arc::downgrade(self);
        let shared = self.sync_shared.clone();
        let rng = self.cfg.rng.clone();
        let handle = tokio::spawn(sync_driver::run(weak, shared, factory, rng));
        *guard = Some(handle);
        Ok(())
    }

    /// The cancellation flags and outcome broadcast behind
    /// [`Core::fetch_attachment`].
    pub(crate) fn blob_fetch_signals(&self) -> &crate::blob_fetch::BlobFetchSignals {
        &self.blob_fetch
    }

    /// Whether [`Core::start_sync`] has run, and therefore whether anything in
    /// this process holds a transport that could reach the relay.
    pub(crate) fn sync_is_active(&self) -> bool {
        self.sync_shared.is_active()
    }

    /// Wake the driver so it drains now rather than at the next inbound frame.
    ///
    /// The same wake `submit` uses, and deliberately so: `SessionEvent::Submit`
    /// already drains blob transfers, so a fetch request rides a path that
    /// exists rather than adding a second notification for the driver to
    /// select on.
    pub(crate) fn poke_sync(&self) {
        if self.sync_shared.is_active() {
            self.sync_shared.poke_submit();
        }
    }

    /// Make a driver waiting out a reconnect delay dial now.
    ///
    /// For a caller with a short, fixed budget — a mobile background run —
    /// that cannot afford the up-to-thirty-second wait a driver suspended
    /// mid-backoff would otherwise finish first. Skips one delay, not the
    /// schedule: a refused dial waits as before. A no-op before
    /// [`Core::start_sync`].
    pub fn wake_sync(&self) {
        if self.sync_shared.is_active() {
            self.sync_shared.wake_reconnect();
        }
    }

    /// Resolves once this vault is shutting down.
    ///
    /// Awaited beside anything that waits on the driver, so a `close` cannot
    /// strand a caller on an answer the aborted driver will never give.
    pub(crate) async fn sync_shutdown_notified(&self) {
        self.sync_shared.shutdown_notified().await;
    }

    /// Start the periodic routine-materialization timer.
    ///
    /// Materializes routines every `interval` while the vault is open, on top
    /// of the pass [`Core::open`] runs at launch; the caller picks the
    /// interval. Without the timer, a client left running never generates
    /// occurrences past the horizon it computed at open. See
    /// `docs/08-features/recurrence-engine.md` §Generation timing.
    ///
    /// Idempotent, and safe to skip: a client that never calls this still
    /// materializes at open. Requires a tokio runtime, which is why it is not
    /// called from [`Core::open`] — that must stay usable without one.
    ///
    /// Materialization is itself idempotent (occurrence ids are derived by
    /// blake3 from the routine id and occurrence instant), so a tick that
    /// generates nothing new is free and ticks may safely overlap a sync
    /// application doing the same work.
    pub fn start_routine_timer(self: &Arc<Self>, interval: Duration) -> Result<(), CoreError> {
        self.ensure_writable()?;
        let mut guard = self.routine_handle.lock();
        if guard.is_some() {
            return Ok(());
        }
        let weak = Arc::downgrade(self);
        let handle = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            // The first tick fires immediately; Core::open already materialized,
            // so skip it rather than doing the same work twice at startup.
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let Some(core) = weak.upgrade() else {
                    return; // Core dropped; nothing left to do.
                };
                if core.is_closed() {
                    return;
                }
                let now_ms = core.cfg.clock.now_ms();
                // Errors are contained: a failed tick must never kill the timer,
                // or one transient DB lock would silently stop all recurrence
                // for the rest of the session.
                let _ = core.submit(Command::MaterializeRoutines { now_ms }).await;
            }
        });
        *guard = Some(handle);
        Ok(())
    }

    /// Parse a capture line into a [`sunrise_domain::TaskDraft`], resolving
    /// `#stream` against this vault's streams and `@context` against its
    /// contexts.
    ///
    /// Clients could call [`sunrise_domain::capture::parse`] directly, but they
    /// would each have to re-implement the same glue — fetch the stream list,
    /// map it to `NamedRef`s, supply the clock. Doing it once here keeps the
    /// clients thin and guarantees every surface resolves names identically,
    /// which is the property `docs/08-features/inbox-and-capture.md` actually
    /// asks for.
    ///
    /// `tz` is a parameter rather than config so the function stays pure with
    /// respect to the host: the caller decides whether that is the system zone
    /// or a fixed one, and tests can pin it.
    ///
    /// Archived streams and contexts are excluded from the candidate sets: an
    /// archived entity is one the user has put away, so `@name` resolving to it
    /// would resurrect it silently. A `@name` with no live match is reported as
    /// [`sunrise_domain::capture::Unresolved::UnknownContext`] and its text
    /// stays in the title, so nothing is lost.
    pub async fn capture(
        &self,
        input: &str,
        tz: &jiff::tz::TimeZone,
    ) -> Result<sunrise_domain::capture::Capture, CoreError> {
        use sunrise_domain::capture::NamedRef;
        self.ensure_open()?;
        let streams = match self.query(Query::StreamList).await? {
            QueryResult::Streams(rows) => rows,
            _ => Vec::new(),
        };
        let contexts = match self.query(Query::Contexts).await? {
            QueryResult::Contexts(rows) => rows,
            _ => Vec::new(),
        };
        let stream_refs = sunrise_domain::with_inbox_alias(
            streams
                .iter()
                .filter(|s| !s.archived)
                .map(|s| NamedRef {
                    id: s.id,
                    name: s.name.as_str(),
                })
                .collect(),
        );
        let context_refs: Vec<NamedRef<'_>> = contexts
            .iter()
            .filter(|c| !c.archived)
            .map(|c| NamedRef {
                id: c.id,
                name: c.name.as_str(),
            })
            .collect();
        let now = sunrise_domain::time::timestamp_at_ms(
            i64::try_from(self.cfg.clock.now_ms()).unwrap_or(i64::MAX),
        )
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH);
        let mut c = sunrise_domain::capture::parse(input, now, tz, &stream_refs, &context_refs);
        c.draft.stream_id = sunrise_domain::home_stream(c.draft.stream_id);
        Ok(c)
    }

    /// **Capture-aside**: parse a mid-session thought and force it to the
    /// Inbox (`docs/08-features/focus-mode.md` §Capture-aside).
    ///
    /// Identical to [`Self::capture`] except that any `#stream` the parser
    /// resolved is dropped, so the draft always lands in the Inbox — *always*,
    /// regardless of the stream the focused task belongs to. That is the whole
    /// point: focus mode is for **not** switching context, so an aside must not
    /// pull the user into a filing decision. `@context` annotations, dates and
    /// priorities are all kept; only the destination is overridden.
    ///
    /// Returns the parsed draft; committing it is a plain
    /// [`Command::CreateTask`], so the caller decides when the write happens.
    pub async fn capture_aside(
        &self,
        input: &str,
        tz: &jiff::tz::TimeZone,
    ) -> Result<sunrise_domain::capture::Capture, CoreError> {
        let mut c = self.capture(input, tz).await?;
        c.draft.stream_id = None;
        Ok(c)
    }

    /// App identity string (`<semver>+<platform>`) for the sync `Hello`.
    pub(crate) fn app_string(&self) -> &str {
        &self.cfg.app
    }

    /// Injected wall clock, in ms since the Unix epoch.
    ///
    /// Public so clients read time through the same `Clock` the engine does,
    /// rather than reaching for `SystemTime::now` and needing their own
    /// determinism-gate exemption. A client that takes time from here inherits
    /// the injected clock in tests for free.
    #[must_use]
    pub fn now_ms(&self) -> u64 {
        self.cfg.clock.now_ms()
    }

    /// Where this vault lives on disk.
    ///
    /// `pub(crate)` on purpose: the only caller is
    /// [`crate::attach`], which needs the blob store rooted beside the
    /// database. A public accessor would invite a client to open the vault
    /// directory itself, and the single-writer guarantee is exactly what
    /// stops that being safe.
    pub(crate) fn vault_dir(&self) -> &std::path::Path {
        &self.cfg.vault_dir
    }

    /// The injected randomness source.
    ///
    /// Attachments mint a per-blob key, and minting it from `OsRng` directly
    /// would put a non-deterministic value in the core — which the
    /// `clippy.toml` gate forbids and which would make an attachment test
    /// unrepeatable.
    pub(crate) fn rng(&self) -> &dyn crate::config::Rng {
        self.cfg.rng.as_ref()
    }

    /// The reported network and the open previews behind the attachment
    /// cache ([`crate::blob_cache`]).
    pub(crate) fn cache_signals(&self) -> &crate::blob_cache::CacheSignals {
        &self.cache
    }

    /// One preference, resolved as [`Query::Preferences`] resolves it, or
    /// `None` when it resolves to an absent default or cannot be read.
    pub(crate) fn resolved_preference(&self, key: &str) -> Option<sunrise_domain::PrefValue> {
        let db = self.db.lock();
        match self.engine.query(&db, Query::Preferences) {
            Ok(QueryResult::Preferences(prefs)) => prefs
                .into_iter()
                .find(|p| p.key == key)
                .and_then(|p| p.value),
            _ => None,
        }
    }

    /// Copy this vault's root key out, for handing to a device being paired.
    ///
    /// See [`crate::keychain::Keychain::export_vault_root_for_pairing`] for why
    /// this exists and why it is named the way it is. Send the result only
    /// through an authenticated encrypted channel — `sunrise_pairing` provides
    /// one — and drop it immediately afterwards.
    ///
    /// It is no longer sufficient on its own. Since ADR-0024 the root keys the
    /// database and wraps secrets at rest, but it does not imply a single
    /// Stream key: those are random and travel in
    /// [`Self::issue_pairing_grant`]. A device handed only this opens a
    /// vault it cannot read.
    #[must_use]
    pub fn export_vault_root_for_pairing(&self) -> sunrise_crypto::keys::VaultRootKey {
        self.engine.keychain().export_vault_root_for_pairing()
    }

    /// Message 1 of a pairing: this account's identity, public halves only.
    ///
    /// **This reads.** Showing a pairing code is not a commitment to pair, so
    /// it leaves nothing behind: a user who opens the screen and closes it has
    /// not changed their vault and has emitted nothing for the other devices to
    /// absorb. The base epochs the grant has to carry are minted at
    /// [`Self::open`] instead — they are a property of the vault rather than of
    /// this call, and were the only reason this function ever wrote.
    ///
    /// It also no longer carries anything worth stealing. The vault root, the
    /// Stream keys and the joiner's cert all move in
    /// [`Self::issue_pairing_grant`], which runs only on a request this device
    /// accepted — and `ID_S_priv` moves nowhere at all, which is `#105`.
    ///
    /// # Errors
    /// Storage failures reading this device's labels or the fold anchor.
    pub fn export_pairing_offer(&self) -> Result<sunrise_pairing::PairingOffer, CoreError> {
        self.ensure_open()?;
        let db = self.db.lock();
        Ok(self.engine.keychain().export_pairing_offer(&db)?)
    }

    /// Message 3 of a pairing: issue the joiner's `DeviceCert` and hand over
    /// the account.
    ///
    /// The step only a device holding `ID_S_priv` can perform, which since
    /// `#105` is the device that created the account and no other. A vault
    /// admitted by pairing answers [`CoreError`] here rather than sponsoring,
    /// and that is the property, not a limitation to route around.
    ///
    /// **This reads too.** Issuing a cert is the sponsor signing a statement
    /// about a device that does not exist yet as far as the op log is
    /// concerned; the `device_cert` op that makes it real is published by the
    /// *joiner* at its own first open, through the ordinary path. So a sponsor
    /// that issues a grant to a user who then abandons the pairing has emitted
    /// nothing and has no orphan device row to clean up.
    ///
    /// # Errors
    /// [`CoreError`] wrapping `KeychainError::IdentitySigningKeyAbsent` on a
    /// device admitted by pairing, `IdentityConflict` when the request answers
    /// another account's offer, and storage failures.
    pub fn issue_pairing_grant(
        &self,
        request: &sunrise_pairing::PairingRequest,
    ) -> Result<sunrise_pairing::PairingGrant, CoreError> {
        self.ensure_open()?;
        // The read bound travels with the keys, so the joiner starts with
        // this device's bound rather than none (#282). Read under the same
        // lock the keys are held under, from the table the engine owns.
        let read_bounds = {
            let db = self.db.lock();
            crate::engine::read_bounds_for_pairing(db.conn())?
        };
        Ok(self
            .engine
            .keychain()
            .issue_pairing_grant(request, read_bounds, self.now_ms())?)
    }

    /// Every Stream key this device holds: `stream_id -> epoch -> key`.
    ///
    /// See [`crate::keychain::Keychain::held_stream_keys`]. It is what a
    /// pairing grant carries and, separately, the only honest way to ask
    /// whether a revocation bounded a device's reads — a revoked device cannot
    /// sponsor a pairing, so the question cannot be put through the grant.
    #[must_use]
    pub fn held_stream_keys(
        &self,
    ) -> std::collections::BTreeMap<[u8; 16], std::collections::BTreeMap<u32, [u8; 32]>> {
        self.engine.keychain().held_stream_keys()
    }

    /// Whether this vault can sponsor a pairing at all.
    ///
    /// False on a vault admitted by pairing, which holds `ID_S_pub` and no
    /// signing key — `#105`. A client should read this before offering an "add a
    /// device" affordance rather than let the user walk a handshake to the point
    /// where the grant fails.
    #[must_use]
    pub fn can_sponsor_pairing(&self) -> bool {
        self.engine.keychain().can_rotate_identity()
    }

    /// Run a whole pairing against this vault in one process.
    ///
    /// See [`crate::keychain::Keychain::pair_device_in_process`]: the same four
    /// calls a real driver makes, with no transport between them. Test support,
    /// and the seam `sunrise-e2e` builds its two-replica fixtures on.
    ///
    /// # Errors
    /// [`CoreError`] wrapping whatever the keychain refuses — including a
    /// sponsor that holds no `ID_S_priv`.
    pub fn pair_device_in_process(
        &self,
        nickname: String,
        platform: String,
        seed_s: [u8; 32],
        seed_d: [u8; 32],
    ) -> Result<sunrise_pairing::PairingPayload, CoreError> {
        self.ensure_open()?;
        let db = self.db.lock();
        Ok(self.engine.keychain().pair_device_in_process(
            &db,
            nickname,
            platform,
            seed_s,
            seed_d,
            self.now_ms(),
        )?)
    }

    /// This device's name, as its own cert carries it and every replica's
    /// device list shows it. `Command::RenameDevice` changes it.
    #[must_use]
    pub fn device_nickname(&self) -> String {
        self.engine.keychain().nickname()
    }

    /// This device's identity-signed cert (canonical CBOR).
    ///
    /// Published automatically as a `device_cert` op at open, so peers learn it
    /// through sync rather than through a manual trust command.
    #[must_use]
    pub fn device_cert(&self) -> Vec<u8> {
        self.engine.keychain().cert_blob()
    }

    /// The account identity this vault belongs to.
    ///
    /// Anchored to `ID_S_pub` rather than to whichever device created the
    /// vault, which is what makes a device cert something the *account* issued.
    #[must_use]
    pub fn identity_id(&self) -> [u8; 16] {
        self.engine.keychain().identity_id()
    }

    /// The account identity's Ed25519 public key (`ID_S_pub`).
    ///
    /// What `POST /api/v1/accounts` registers as `identity_signing_pub`. Raw
    /// bytes; the wire form is base64url no-pad.
    #[must_use]
    pub fn identity_signing_pub(&self) -> [u8; 32] {
        self.engine.keychain().identity_signing_pub()
    }

    /// The account identity's X25519 public key (`ID_D_pub`).
    ///
    /// What `POST /api/v1/accounts` registers as `identity_dh_pub`, and the
    /// recipient every `key_envelope` seals a second copy to so that a
    /// recovered identity can read the vault's history.
    #[must_use]
    pub fn identity_dh_pub(&self) -> [u8; 32] {
        self.engine.keychain().identity_dh_pub()
    }

    /// Whether this vault holds `ID_D_priv` — and so whether it can produce a
    /// recovery blob at all.
    ///
    /// True on the device that created the account and false on every device
    /// admitted by pairing. See
    /// [`crate::keychain::Keychain::holds_only_copy_of_identity_key`] for what
    /// a client is expected to do with the answer, which is to surface it.
    #[must_use]
    pub fn holds_identity_key(&self) -> bool {
        self.engine.keychain().holds_only_copy_of_identity_key()
    }

    /// Seal this account's identity keys into a recovery blob under `seed`.
    ///
    /// `seed` is the 32 bytes behind the user's BIP-39 recovery code
    /// (`sunrise_crypto::bip39`), which the caller generates, shows to the
    /// user once, and does not store. The blob is what
    /// `POST /api/v1/accounts` uploads and what
    /// `GET /api/v1/accounts/me/recovery_blob` serves back.
    ///
    /// # Errors
    /// [`CoreError`] wrapping
    /// [`crate::keychain::KeychainError::IdentitySecretAbsent`] on a device
    /// admitted by pairing, which holds no `ID_D_priv` to seal.
    pub fn seal_recovery_blob(&self, seed: &[u8; 32]) -> Result<Vec<u8>, CoreError> {
        self.ensure_open()?;
        let db = self.db.lock();
        Ok(self.engine.seal_recovery_blob(&db, seed)?)
    }

    /// This device's stable id.
    ///
    /// The OIDC login binds a token to it (`device_id` claim), and the relay
    /// refuses a token whose claim names a different device — so a token
    /// lifted off this machine is useless on another one.
    #[must_use]
    pub fn device_id(&self) -> [u8; 16] {
        self.engine.keychain().device_id()
    }

    /// This device's Ed25519 signing public key (`D_S_pub`).
    ///
    /// What `POST /api/v1/devices` registers as `device_pub_s`, and therefore
    /// what the relay checks every `X-Sunrise-Device-Sig` against. Raw bytes;
    /// `sunrise_http_sig::device_pub_b64` puts them in the wire form, which is
    /// the encoding the relay's own validator reads and the one a caller that
    /// invented its own got wrong.
    #[must_use]
    pub fn device_signing_pub(&self) -> [u8; 32] {
        self.engine.keychain().device_signing_pub()
    }

    /// Sign `message` with this device's signing key; 64 raw Ed25519 bytes.
    ///
    /// The key itself is not obtainable, here or from [`crate::keychain`]:
    /// `D_S_priv` stays wrapped under the vault root, and a caller that needs a
    /// bound request needs signatures rather than the secret that makes them.
    /// See [`Self::device_signer`] for the shape a transport takes.
    #[must_use]
    pub fn sign_with_device_key(&self, message: &[u8]) -> [u8; 64] {
        self.engine.keychain().sign_device(message)
    }

    /// The device binding a transport presents, for the relay device row
    /// `relay_device_id` names.
    ///
    /// `relay_device_id` is the ULID the relay minted at registration and
    /// returned from `POST /api/v1/devices` — not [`Self::device_id`], which is
    /// this vault's own 16-byte id and is a name the relay holds for no device
    /// but the one registering. Handing the wrong one over produces a signature
    /// that verifies against nothing, which the relay reports as a bad *bearer*
    /// so that a caller cannot enumerate an account's devices.
    ///
    /// The clock comes from [`crate::CoreConfig`], so the `Date` this signs is
    /// the one the rest of the core reads and a test can skew it.
    #[must_use]
    pub fn device_signer(
        self: &Arc<Self>,
        relay_device_id: impl Into<String>,
    ) -> Arc<dyn sunrise_sync::DeviceSigner> {
        Arc::new(CoreDeviceSigner {
            core: Arc::clone(self),
            relay_device_id: relay_device_id.into(),
        })
    }

    /// The vault database, locked.
    ///
    /// `pub(crate)` so that the accessors for one table can live in the module
    /// that owns that table rather than accumulating here — which is the split
    /// `relay_intents` and `blob_sync` are, and the one the file-size gate asks
    /// for by name: "a group of symbols that share a table".
    ///
    /// Everything the lock rules say still applies to a caller that takes it:
    /// read, write, and *drop the guard* before any `.await`. The driver's
    /// `Send` futures depend on it.
    pub(crate) fn db(&self) -> parking_lot::MutexGuard<'_, Db> {
        self.db.lock()
    }

    /// Count of unacked outbox rows (DB truth).
    pub(crate) fn sync_pending(&self) -> Result<u64, CoreError> {
        let db = self.db.lock();
        Ok(sunrise_storage::Outbox::pending_count(&db)?)
    }

    /// Build the subscribe set: every known stream — the vault-meta stream, the
    /// Inbox, every stream we have ops for, and every declared stream — with
    /// its per-`(device)` cursors from `sync_cursors`.
    ///
    /// Both fixed ids are seeded unconditionally. They are the two streams a
    /// vault can hold ops for while having no row that names them: the meta
    /// stream has no `streams` row at all, and the Inbox's row only appears
    /// once a task lands in it. A subscribe set that omitted either would
    /// silently never receive that stream's ops — including, since ADR-0024,
    /// the `key_envelope` ops that carry its keys.
    /// The configured anti-entropy resync interval, when sync is configured.
    pub(crate) fn sync_resync_interval(&self) -> Option<std::time::Duration> {
        self.cfg.sync.as_ref().map(|s| s.resync_interval)
    }

    /// The shared bearer this vault's sync sessions present.
    ///
    /// One cell per `Core`, handed out by clone. Writing through it reaches
    /// both the live session (as a `0x12 RefreshToken` frame) and the next
    /// reconnect, whether or not sync was configured at open — which is what
    /// makes it usable from the FFI seam, where the URL and the first bearer
    /// only arrive at `start_sync`.
    #[must_use]
    pub fn sync_credential(&self) -> TokenSource {
        self.sync_credential.clone()
    }

    pub(crate) fn sync_subscribe_entries(&self) -> Result<Vec<SubscribeEntry>, CoreError> {
        use rusqlite::params;
        let db = self.db.lock();
        let conn = db.conn();
        let mut streams: std::collections::BTreeSet<[u8; 16]> = std::collections::BTreeSet::new();
        streams.insert(crate::engine::META_STREAM);
        streams.insert(sunrise_domain::PRIVATE_DOMAIN_BYTES);
        {
            let mut stmt = conn.prepare("SELECT DISTINCT stream_id FROM ops")?;
            let rows = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0))?;
            for row in rows {
                if let Some(id) = to16(&row?) {
                    streams.insert(id);
                }
            }
        }
        {
            let mut stmt = conn.prepare("SELECT stream_id FROM streams WHERE deleted = 0")?;
            let rows = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0))?;
            for row in rows {
                if let Some(id) = to16(&row?) {
                    streams.insert(id);
                }
            }
        }
        let mut entries = Vec::with_capacity(streams.len());
        for stream_id in streams {
            let mut stmt = conn.prepare(
                "SELECT device_id, last_applied_seq FROM sync_cursors WHERE stream_id = ?",
            )?;
            let rows = stmt.query_map(params![&stream_id[..]], |r| {
                Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, i64>(1)?))
            })?;
            let mut cursors = Vec::new();
            for row in rows {
                let (dev, seq) = row?;
                let Some(device_id) = to16(&dev) else {
                    continue;
                };
                cursors.push(CursorEntry {
                    device_id,
                    last_applied_seq: u64::try_from(seq).unwrap_or(0),
                });
            }
            entries.push(SubscribeEntry {
                grant: None,
                cursors,
                stream_id,
            });
        }
        Ok(entries)
    }

    /// Load unacked outbox rows (skipping in-flight op ids), grouped by stream
    /// in enqueue order, each op paired with its sealed envelope bytes.
    pub(crate) fn sync_outbox_grouped(
        &self,
        skip: &HashSet<[u8; 16]>,
    ) -> Result<Vec<OutboxGroup>, CoreError> {
        let db = self.db.lock();
        let unacked = sunrise_storage::Outbox::list_unacked(&db)?;
        // Preserve first-seen stream order for stable batch grouping.
        let mut order: Vec<[u8; 16]> = Vec::new();
        let mut groups: std::collections::HashMap<[u8; 16], Vec<OutboxOp>> =
            std::collections::HashMap::new();
        for entry in unacked {
            if skip.contains(&entry.op_id) {
                continue;
            }
            let Some(env) = sunrise_storage::OpLog::get_envelope(&db, &entry.op_id)? else {
                continue;
            };
            groups
                .entry(entry.stream_id)
                .or_insert_with(|| {
                    order.push(entry.stream_id);
                    Vec::new()
                })
                .push((entry.op_id, env));
        }
        Ok(order
            .into_iter()
            .map(|s| {
                let ops = groups.remove(&s).unwrap_or_default();
                (s, ops)
            })
            .collect())
    }

    /// Mark `op_ids` acked in the persistent outbox; returns the new pending
    /// count.
    pub(crate) fn sync_mark_acked(&self, op_ids: &[[u8; 16]]) -> Result<u64, CoreError> {
        let now = self.cfg.clock.now_ms();
        let mut db = self.db.lock();
        db.with_tx(|tx| -> rusqlite::Result<()> {
            for id in op_ids {
                sunrise_storage::Outbox::mark_acked(tx, id, now)
                    .map_err(|_| rusqlite::Error::ExecuteReturnedResults)?;
            }
            Ok(())
        })?;
        Ok(sunrise_storage::Outbox::pending_count(&db)?)
    }

    /// What this vault holds about op chains (ADR-0043): fork evidence,
    /// digest disagreements with peers, and ops it knows it is missing. The
    /// input to an integrity indicator.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; storage failures.
    pub fn chain_integrity(&self) -> Result<crate::ChainIntegrity, CoreError> {
        self.ensure_open()?;
        let db = self.db.lock();
        Ok(self.engine.chain_integrity(&db)?)
    }

    /// How many ops this vault knows it should hold and does not. The sync
    /// driver re-subscribes when this grows. A read failure reads as no
    /// change, which leaves the timer as the backstop it already is.
    pub(crate) fn sync_chain_wanted(&self) -> u64 {
        let db = self.db.lock();
        self.engine.chain_integrity(&db).map_or(0, |c| c.wanted)
    }

    /// Publish every stream digest that is due, and wake the outbox drain if
    /// any was written. Returns how many were. A failure is logged and
    /// publishes nothing; the next resync tick tries again.
    pub(crate) fn sync_publish_due_digests(&self) -> usize {
        let written = {
            let mut db = self.db.lock();
            match self.engine.publish_due_stream_digests(&mut db) {
                Ok(n) => n,
                Err(e) => {
                    tracing::warn!(
                        ev = "core.chain.digest_publish_failed",
                        cause = %e,
                        "stream digests were not published; the next resync retries"
                    );
                    0
                }
            }
        };
        if written > 0 && self.sync_shared.is_active() {
            self.sync_shared.poke_submit();
        }
        self.sync_compact_if_due();
        written
    }

    /// Run op-log compaction from the sync driver's tick, at most once per
    /// [`COMPACT_EVERY_MS`]. A failure is logged and retried on the next
    /// day's tick; nothing it would have folded is lost by waiting.
    pub(crate) fn sync_compact_if_due(&self) {
        // The daily snapshot first, so it predates whatever this folds away.
        self.snapshot_if_due();
        let now_ms = self.cfg.clock.now_ms();
        {
            let mut last = self.last_compaction_ms.lock();
            if last.is_some_and(|t| now_ms.saturating_sub(t) < COMPACT_EVERY_MS) {
                return;
            }
            *last = Some(now_ms);
        }
        let policy = *self.compaction_policy.lock();
        let mut db = self.db.lock();
        if let Err(e) = self.engine.compact_op_log(&mut db, &policy) {
            tracing::warn!(
                ev = "core.compaction.failed",
                cause = %e,
                "the op log was not compacted; the next day's tick retries"
            );
        }
    }

    /// Replace what op-log compaction may fold: the retention window, how long
    /// a silent device is waited for, and how often the compactor rewrites a
    /// stream's snapshot (ADR-0059).
    pub fn set_compaction_policy(&self, policy: crate::engine::CompactionPolicy) {
        *self.compaction_policy.lock() = policy;
    }

    /// The compaction policy in force.
    #[must_use]
    pub fn compaction_policy(&self) -> crate::engine::CompactionPolicy {
        *self.compaction_policy.lock()
    }

    /// Fold this vault's op log below every floor its policy allows, now,
    /// whatever the sync driver's cadence (ADR-0059).
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; storage failures.
    pub fn compact_op_log(&self) -> Result<crate::engine::CompactionReport, CoreError> {
        self.ensure_open()?;
        self.ensure_writable()?;
        let policy = *self.compaction_policy.lock();
        let mut db = self.db.lock();
        Ok(self.engine.compact_op_log(&mut db, &policy)?)
    }

    /// Rebuild this vault's projection from its local op log: clear the
    /// entity rows, their side tables, the task search index and the merge
    /// state, and fold every applied entity op again, in one transaction
    /// (issue #441). See [`Engine::rebuild_projection`].
    ///
    /// The vault is copied first, to `<vault>.pre-rebuild.bak`, which the
    /// next open deletes ([`Db::back_up_for_rebuild`]).
    ///
    /// Nothing is broadcast on `changes()`: every row may have been
    /// rewritten, so a client re-reads what it shows.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; [`DbError::RebuildBackup`] when the
    /// copy cannot be written, and nothing is rebuilt;
    /// [`EngineError::Invalid`] for an op in the log that cannot be read;
    /// storage failures. On any error the projection is left as it was.
    pub fn rebuild_projection(&self) -> Result<crate::engine::RebuildReport, CoreError> {
        self.ensure_open()?;
        self.ensure_writable()?;
        let mut db = self.db.lock();
        db.back_up_for_rebuild()?;
        Ok(self.engine.rebuild_projection(&mut db)?)
    }

    /// Bring the word index of search into line with the vault's content
    /// language (`search.content_language`, ADR-0052 §6), in the background:
    /// it is re-tokenized into a shadow index a batch at a time, each batch
    /// its own transaction with the vault released between them, and swapped
    /// in with the last. Search answers from the old index until the swap,
    /// and a re-index cut short resumes where it stopped at the next call.
    ///
    /// Cheap when the index already suits the language, which is the common
    /// case, so a client may call it after every open and after the language
    /// changes, here or on another device. Returns the last step's progress.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; storage failures, after which the
    /// index is the old one and the next call resumes.
    pub async fn reindex_search(&self) -> Result<crate::engine::SearchReindex, CoreError> {
        loop {
            self.ensure_open()?;
            self.ensure_writable()?;
            let step = {
                let mut db = self.db.lock();
                self.engine.reindex_search_step(&mut db)?
            };
            if step.finished {
                return Ok(step);
            }
            tracing::debug!(
                ev = "core.search.reindex_progress",
                n_docs = step.copied,
                n_total = step.total,
                "the word index re-index is part way through"
            );
            tokio::task::yield_now().await;
        }
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        // Best-effort: signal the driver and abort the task so it never leaks.
        // (Can't await a join in `Drop`; abort is sufficient — the driver only
        // yields at `.await` points, never mid-DB-write.)
        self.sync_shared.request_shutdown();
        if let Some(h) = self.sync_handle.lock().take() {
            h.abort();
        }
    }
}

/// The [`sunrise_sync::DeviceSigner`] a [`Core`] hands its transport.
///
/// Holds the `Core`, not a key: `sign` reaches through to
/// [`Core::sign_with_device_key`], so `D_S_priv` stays wrapped under the vault
/// root and the transport layer never has a copy to leak, log or serialize.
/// `now_ms` reads the injected clock for the same reason the core does
/// everywhere else — the `Date` it stamps is signed, and an ambient clock here
/// would be both a determinism-gate violation and untestable.
struct CoreDeviceSigner {
    core: Arc<Core>,
    relay_device_id: String,
}

impl std::fmt::Debug for CoreDeviceSigner {
    /// Names the device row and nothing else. The relay device id is an
    /// opaque identifier the relay itself minted, not a secret and not a
    /// user identifier; the key it signs with is not reachable from here to
    /// print in the first place.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoreDeviceSigner")
            .field("relay_device_id", &self.relay_device_id)
            .finish_non_exhaustive()
    }
}

impl sunrise_sync::DeviceSigner for CoreDeviceSigner {
    fn device_id(&self) -> String {
        self.relay_device_id.clone()
    }

    fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.core.sign_with_device_key(message)
    }

    fn now_ms(&self) -> u64 {
        self.core.now_ms()
    }
}

/// The id the vault lock records for this holder.
///
/// A browser worker has no process id, and `std::process::id` panics on
/// `wasm32-unknown-unknown` rather than saying so; the web build records 0,
/// the same value a contender reads from an unreadable owner file.
fn holder_pid() -> u32 {
    #[cfg(all(target_family = "wasm", target_os = "unknown"))]
    {
        0
    }
    #[cfg(not(all(target_family = "wasm", target_os = "unknown")))]
    {
        std::process::id()
    }
}

fn format_iso8601(ms: u64) -> String {
    // Reuse the same civil-date math as sunrise-log; for simplicity we
    // stringify ms-since-epoch as an integer here. Prod prefers RFC 3339
    // but the lock-file payload is human-readable for debugging only.
    format!("{ms}")
}

mod identity_chain;
mod key_bundle;
mod notify;
mod place;
mod planner;
mod published;
mod repair;
mod search_reader;
mod share;
mod share_records;
mod shared_read;
mod shared_replica;
mod snapshot;
mod vault_card;
mod vault_snapshot;

pub use share::ReceivedShare;
pub use shared_read::{SharedPending, SharedRead, SharedStreamReader};
pub(crate) use shared_replica::SharedSubscription;
pub use shared_replica::{AcceptedStream, SharedApplied};

pub use place::TaskPlaceStatus;
pub use planner::{PlanCommitResult, PlanUndoResult, PLAN_CACHE_SIZE};
pub(crate) use repair::OpenMode;

#[cfg(test)]
mod tests;
