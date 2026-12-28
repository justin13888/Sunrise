//! Snapshots of the vault (`docs/04-storage/snapshots.md`): taking one,
//! listing and verifying them, the automatic daily one, putting one back,
//! and opening one as a read-only view.
//!
//! The files are `sunrise-storage`'s ([`sunrise_storage::snapshot`]); what
//! this adds is the clock and build that stamp each one, the vault's key
//! (which stays in the keychain), the vault lock around a restore, and the
//! read-only [`Core`] a snapshot opens as.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use sunrise_storage::backup::replaced::ReplacedVault;
use sunrise_storage::snapshot::retention::{RetentionPolicy, DAY_MS};
use sunrise_storage::{Db, DbError, MigrationStamp, Snapshot, SnapshotKind, SnapshotVerification};

use super::{format_iso8601, holder_pid, Core, CoreError};
use crate::config::CoreConfig;
use crate::engine::Engine;
use crate::keychain::Keychain;
use crate::sync_driver::{SyncShared, TokenSource};
use crate::unlock::Unlock;
use crate::vault_lock::VaultLock;

/// How long after the newest daily snapshot the next one is due.
pub(crate) const SNAPSHOT_EVERY_MS: u64 = DAY_MS;

/// The first open after a restore (ADR-0079): the files restores replaced
/// since an open last took account of them. Empty at every other open.
pub(super) struct Restored {
    replaced: Vec<PathBuf>,
    to_replay: Vec<ReplacedVault>,
}

impl Restored {
    /// Raise this device's floors from the replaced files. Before anything in
    /// the open signs.
    ///
    /// # Errors
    /// Storage failures, and a note that exists and cannot be read: going on
    /// without it could sign a position twice, which loses an edit.
    pub(super) fn begin(engine: &Engine, db: &mut Db, vault: &Path) -> Result<Self, CoreError> {
        let replaced = Db::replaced_by_restore(vault).map_err(|source| DbError::Restore {
            backup: vault.to_path_buf(),
            source,
        })?;
        let to_replay = engine.raise_own_seq_floors(db, &replaced)?;
        Ok(Self {
            replaced,
            to_replay,
        })
    }

    /// Replay what the replaced files hold and this vault does not, and
    /// forget them. Never fails the open: a storage failure keeps the note,
    /// so the next open tries again, and the floors are in place either way.
    pub(super) fn finish(self, engine: &Engine, db: &mut Db, vault: &Path) {
        if self.replaced.is_empty() {
            return;
        }
        for file in &self.to_replay {
            if let Err(e) = engine.replay_replaced(db, file) {
                tracing::warn!(
                    ev = "core.restore.replay_failed",
                    cause = %e,
                    "the vault a restore replaced could not be replayed; the next open tries again"
                );
                return;
            }
        }
        if let Err(e) = Db::forget_replaced(vault) {
            tracing::warn!(
                ev = "core.restore.note_not_deleted",
                cause = %e,
                "what a restore replaced will be read again at the next open"
            );
        }
    }
}

impl Core {
    /// Take a snapshot of the vault now, of kind `manual`, which retention
    /// never prunes, and prune the others retention no longer keeps.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; [`CoreError::ReadOnlySnapshot`] on
    /// a snapshot's view; [`sunrise_storage::DbError::Snapshot`] when it
    /// cannot be written, and nothing half-written is listed.
    pub fn create_snapshot(&self) -> Result<Snapshot, CoreError> {
        self.ensure_open()?;
        self.ensure_writable()?;
        let snap = self.take_snapshot(SnapshotKind::Manual)?;
        self.prune_snapshots();
        Ok(snap)
    }

    /// The snapshots of the vault in `vault_dir`, newest first. Read with
    /// nothing open, so a client can list them for a vault that will not
    /// open.
    #[must_use]
    pub fn list_snapshots(vault_dir: &Path) -> Vec<Snapshot> {
        Db::list_snapshots(&vault_dir.join("vault.db"))
    }

    /// This vault's snapshots, newest first ([`Self::list_snapshots`]).
    #[must_use]
    pub fn snapshots(&self) -> Vec<Snapshot> {
        Self::list_snapshots(&self.cfg.vault_dir)
    }

    /// Check the snapshot `id`: SQLite's `quick_check`, SQLCipher's check of
    /// every page's HMAC, and its SHA-256 against its sidecar
    /// ([`Db::verify_snapshot`]). The file is read, never changed.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close;
    /// [`sunrise_storage::DbError::NoSuchSnapshot`] for an id that is not
    /// listed; [`sunrise_storage::DbError::Snapshot`] for a file that cannot
    /// be read at all.
    pub fn verify_snapshot(&self, id: &str) -> Result<SnapshotVerification, CoreError> {
        self.ensure_open()?;
        let snap = Db::find_snapshot(&self.cfg.vault_dir.join("vault.db"), id)?;
        Ok(self.engine.keychain().verify_snapshot_db(&snap.path)?)
    }

    /// Put the snapshot `id` back in the place of the closed vault in
    /// `cfg.vault_dir`, under the vault's lock, and return where the vault
    /// it replaced was moved ([`Db::restore_snapshot`]). The snapshot is
    /// copied, so it is still there afterwards, and nothing is deleted. The
    /// next [`Self::open`] opens it, and migrates it if it is behind.
    ///
    /// # Errors
    /// [`CoreError::VaultLock`] while the vault is open, and nothing is moved;
    /// [`sunrise_storage::DbError::NoSuchSnapshot`] for an id that is not
    /// listed; [`sunrise_storage::DbError::Restore`] for a move or copy that
    /// failed.
    pub fn restore_snapshot(cfg: &CoreConfig, id: &str) -> Result<Option<PathBuf>, CoreError> {
        let started_at = format_iso8601(cfg.clock.now_ms());
        let _lock = VaultLock::acquire(&cfg.vault_dir, holder_pid(), &started_at)?;
        let replaced = Db::restore_snapshot(&cfg.vault_dir.join("vault.db"), id)?;
        tracing::info!(
            ev = "core.snapshot.restored",
            "put a snapshot back in the vault's place"
        );
        Ok(replaced)
    }

    /// Open the snapshot `id` of the vault in `cfg.vault_dir` as a read-only
    /// view: a [`Core`] whose queries answer from the snapshot and which
    /// refuses every [`crate::Command`] with [`CoreError::ReadOnlySnapshot`].
    ///
    /// It takes no lock, so it opens beside the live vault, open here or in
    /// another process, and never syncs, compacts, migrates or snapshots
    /// anything. The file is opened read-only ([`Db::open_read_only`]): an
    /// older snapshot is read through a migrated temporary copy, and the
    /// snapshot itself is never written. Attachments are read from the
    /// chunks the snapshot kept. Shared Streams, whose replicas a snapshot
    /// does not hold, are not readable in it.
    ///
    /// # Errors
    /// [`sunrise_storage::DbError::NoSuchSnapshot`] for an id that is not
    /// listed; [`sunrise_storage::DbError::StorageVTooNew`] for one a newer
    /// build took; a key that does not open it, as [`Self::open`].
    pub async fn open_snapshot(
        cfg: CoreConfig,
        unlock: Unlock,
        id: &str,
    ) -> Result<Self, CoreError> {
        let snapshot = Db::find_snapshot(&cfg.vault_dir.join("vault.db"), id)?;
        let (vault_root, identity_seed) = unlock.into_parts();
        let mut db = Db::open_read_only(&snapshot.path, &vault_root)?;
        // Both identity rows are in any snapshot of a vault that was open,
        // so this loads and writes nothing; were it to try, the read-only
        // connection would refuse.
        let keychain = Arc::new(Keychain::open_named(
            &mut db,
            vault_root,
            cfg.clock.as_ref(),
            cfg.rng.as_ref(),
            &identity_seed,
            None,
        )?);
        let reader_clock = Arc::new(crate::config::ReportedZoneClock::new(cfg.clock.clone()));
        let engine = Engine::new(
            reader_clock.clone(),
            cfg.hlc.clone(),
            cfg.rng.clone(),
            keychain,
        );
        let (changes_tx, _) = tokio::sync::broadcast::channel(16);
        let (sync_tx, _) = tokio::sync::broadcast::channel(4);
        let sync_shared = SyncShared::new(sync_tx.clone(), 0);
        tracing::info!(
            ev = "core.snapshot.opened_read_only",
            storage_v = u64::from(snapshot.meta.storage_v),
            "opened a snapshot as a read-only view"
        );
        Ok(Self {
            cfg,
            search_reader: parking_lot::Mutex::default(),
            db: parking_lot::Mutex::new(db),
            _vault_lock: None,
            read_only: Some(snapshot),
            last_daily_snapshot_ms: parking_lot::Mutex::new(None),
            engine,
            changes_tx,
            sync_tx,
            sync_shared,
            sync_credential: TokenSource::empty(),
            sync_handle: parking_lot::Mutex::new(None),
            routine_handle: parking_lot::Mutex::new(None),
            search_upkeep: parking_lot::Mutex::new(None),
            blob_fetch: Arc::new(crate::blob_fetch::BlobFetchSignals::new()),
            cache: crate::blob_cache::CacheSignals::default(),
            transfers: crate::blob_transfer::TransferSignals::default(),
            removals: crate::blob_removal::Live::default(),
            relay_files: crate::blob_reupload::RelayFiles::default(),
            compaction_policy: parking_lot::Mutex::new(crate::engine::CompactionPolicy::default()),
            last_compaction_ms: parking_lot::Mutex::new(None),
            published_snapshots: parking_lot::Mutex::new(std::collections::HashMap::new()),
            pin_looks: parking_lot::Mutex::default(),
            own_replayed: parking_lot::Mutex::default(),
            published_key_bundle: parking_lot::Mutex::new(None),
            published_identity_chain: parking_lot::Mutex::new(None),
            restored_from_code: false,
            routines_moved: std::sync::atomic::AtomicBool::new(false),
            reader_clock,
            place_presence: parking_lot::Mutex::new(sunrise_domain::Presence::new()),
            plans: parking_lot::Mutex::new(super::planner::PlanCache::default()),
            shared_replicas: parking_lot::Mutex::new(std::collections::HashMap::new()),
            closed: parking_lot::Mutex::new(false),
        })
    }

    /// The snapshot this core is a read-only view of, or `None` for the
    /// vault itself.
    #[must_use]
    pub fn viewed_snapshot(&self) -> Option<&Snapshot> {
        self.read_only.as_ref()
    }

    /// Refuse a write on a snapshot's view.
    ///
    /// # Errors
    /// [`CoreError::ReadOnlySnapshot`] on a view from [`Self::open_snapshot`].
    pub(crate) fn ensure_writable(&self) -> Result<(), CoreError> {
        match &self.read_only {
            Some(snap) => Err(CoreError::ReadOnlySnapshot {
                id: snap.id.clone(),
            }),
            None => Ok(()),
        }
    }

    /// Take the daily snapshot if more than a day has passed since the
    /// newest one, then prune. Called at open and from the sync driver's
    /// daily tick before compaction, so a snapshot always predates the ops
    /// compaction folds away.
    ///
    /// Never fails: a snapshot that cannot be taken is logged, and the next
    /// call tries again. A view of a snapshot takes none.
    pub(crate) fn snapshot_if_due(&self) {
        if self.read_only.is_some() || self.is_closed() {
            return;
        }
        let now_ms = self.cfg.clock.now_ms();
        let last = {
            let mut last = self.last_daily_snapshot_ms.lock();
            if last.is_none() {
                *last = self
                    .snapshots()
                    .iter()
                    .filter(|s| s.meta.kind == SnapshotKind::Daily)
                    .map(|s| s.meta.created_at_ms)
                    .max();
            }
            *last
        };
        if last.is_some_and(|t| now_ms.saturating_sub(t) < SNAPSHOT_EVERY_MS) {
            return;
        }
        match self.take_snapshot(SnapshotKind::Daily) {
            Ok(_) => {
                *self.last_daily_snapshot_ms.lock() = Some(now_ms);
                self.prune_snapshots();
            }
            Err(e) => tracing::warn!(
                ev = "core.snapshot.failed",
                cause = %e,
                "the daily snapshot was not taken; the vault opens without it and the next tick retries"
            ),
        }
    }

    /// Write a snapshot of `kind`, stamped by this core's clock and build.
    fn take_snapshot(&self, kind: SnapshotKind) -> Result<Snapshot, CoreError> {
        let stamp = MigrationStamp {
            commit: &self.cfg.build_commit,
            now_ms: self.cfg.clock.now_ms(),
        };
        let db = self.db.lock();
        Ok(db.create_snapshot(kind, stamp)?)
    }

    /// Drop the snapshots retention no longer keeps. Best-effort.
    fn prune_snapshots(&self) {
        let _db = self.db.lock();
        Db::prune_snapshots(
            &self.cfg.vault_dir.join("vault.db"),
            self.cfg.clock.now_ms(),
            &RetentionPolicy::default(),
        );
    }

    /// The attachment store this core reads: the vault's `blobs/`, or the
    /// chunks a snapshot kept on its view.
    pub(crate) fn blob_store(
        &self,
    ) -> Result<sunrise_storage::BlobStore, sunrise_storage::BlobStoreError> {
        match &self.read_only {
            Some(snap) => Ok(sunrise_storage::BlobStore::at(&snap.blobs_dir())),
            None => sunrise_storage::BlobStore::new(self.vault_dir()),
        }
    }
}
