//! Letting go of the files the owner of a shared Stream removed (#1581).
//!
//! A share's blob store holds this device's copy of the owner's files. The
//! account's own rule applies to it: a removed file is erased 30 days after the
//! op that removed it (`crate::blob_removal`), unless it was restored before
//! then. The replica says which files those are, in the same tables.
//!
//! A replica that may be behind erases nothing, since the restore could be the
//! next op to arrive: a pass runs only in a session that has read every share it
//! subscribes to, and leaves out one with an op it could not apply or knows it
//! lacks, for as long as it may lack it, and a file removed where a device of the
//! owner's has two histories: a replica joins no other one. A share that is no
//! longer read, because it expired or the owner ended it, is as current as it will
//! ever be. Its removed files go too, with a fork or without.

use super::{held_shares, load_reader, ShareKey};
use crate::blob_removal::{shared, Forks, Removal};
use crate::core::{Core, CoreError};
use crate::engine::Engine;
use rusqlite::params;
use sunrise_storage::{BlobStore, Db};
use sunrise_sync::SyncState;

impl Core {
    /// Look, once an hour, at the files in every share's blob store, and erase
    /// those that were removed 30 days ago. One share that cannot be looked at
    /// holds up no other.
    pub(crate) async fn erase_removed_shared_files(&self) {
        let now_ms = i64::try_from(self.now_ms()).unwrap_or(i64::MAX);
        if !self.removals().shares_due(now_ms) {
            return;
        }
        let shares = held_shares(&self.db.lock()).map(|held| {
            held.iter()
                .map(|h| (h.granter_identity_id, h.stream_id))
                .collect::<Vec<ShareKey>>()
        });
        let each = match shares {
            Ok(shares) => shares,
            Err(e) => return note_failed(&e.into()),
        };
        for key in each {
            if let Err(e) = self.erase_removed_files_of(key, now_ms).await {
                note_failed(&e);
            }
        }
    }

    async fn erase_removed_files_of(&self, key: ShareKey, now_ms: i64) -> Result<(), CoreError> {
        if !self.shared_blob_dir(key).exists() {
            return Ok(());
        }
        let store = self.shared_blob_store(key)?;
        while self
            .with_erasable(key, |replica, _| shared::note_removals(replica, now_ms))?
            .unwrap_or(false)
        {
            tokio::task::yield_now().await;
        }
        let mut after = [0; 16];
        while let Some(page) = self.removed_copies(key, &mut after)? {
            for removal in page.iter().filter(|r| r.is_over(now_ms)) {
                self.erase_removed_copy(key, &store, removal, now_ms)?;
                tokio::task::yield_now().await;
            }
        }
        Ok(())
    }

    /// The next few removals in the share `key` ([`shared::next_removals`]).
    pub(in crate::core) fn removed_copies(
        &self,
        key: ShareKey,
        after: &mut [u8; 16],
    ) -> Result<Option<Vec<Removal>>, CoreError> {
        let page = self.with_erasable(key, |replica, forks| {
            shared::next_removals(replica.conn(), after, forks)
        })?;
        Ok(page.flatten())
    }

    /// Erase one of them, if it still is one. The locks are held until its bytes
    /// are gone, so that no restore can come in between.
    pub(in crate::core) fn erase_removed_copy(
        &self,
        key: ShareKey,
        store: &BlobStore,
        removal: &Removal,
        now_ms: i64,
    ) -> Result<(), CoreError> {
        self.with_erasable(key, |replica, forks| {
            shared::erase_copy(replica, store, removal, forks, now_ms)
        })?;
        Ok(())
    }

    /// Run `step` on the replica of the share `key`, unless it is gone or may be
    /// behind. Typing waits for the locks this holds, so a step is short, and
    /// whatever one step concluded is asked again in the next.
    fn with_erasable<T>(
        &self,
        key: ShareKey,
        step: impl FnOnce(&mut Db, Forks) -> Result<T, CoreError>,
    ) -> Result<Option<T>, CoreError> {
        let db = self.db.lock();
        if self.sync_state() != SyncState::Live || !self.replica_path(key).exists() {
            return Ok(None);
        }
        let mut replicas = self.shared_replicas.lock();
        let replica = self.share_replica(&db, &mut replicas, key)?;
        let forks = if !self.is_read(&db, key)? {
            Forks::Ignore
        } else if self.is_behind(&db, replica, key)? {
            return Ok(None);
        } else {
            Forks::HoldBack
        };
        step(replica, forks).map(Some)
    }

    /// Whether ops of the share `key` still arrive.
    fn is_read(&self, db: &Db, key: ShareKey) -> Result<bool, CoreError> {
        let now_ms = self.now_ms();
        let expired = held_shares(db)?
            .iter()
            .filter(|h| (h.granter_identity_id, h.stream_id) == key)
            .all(|h| h.expires_at_ms.is_some_and(|at| now_ms >= at));
        Ok(!expired && matches!(load_reader(db, key)?, Some((_, None))))
    }

    /// Whether this device knows of an op of the share `key` that is not in its
    /// `replica`: it waits for a cert or a key, a newer build wrote it, or
    /// another names it as its predecessor and it never came.
    fn is_behind(&self, db: &Db, replica: &Db, key: ShareKey) -> Result<bool, CoreError> {
        let (needs_update, _) = self.sync_live().gap_fields();
        let newer = needs_update
            .iter()
            .any(|n| n.granter_identity_id == Some(key.0) && n.stream_id == key.1);
        let waiting: bool = db.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM shared_stream_pending
                            WHERE granter_identity_id = ?1 AND stream_id = ?2)",
            params![&key.0[..], &key.1[..]],
            |r| r.get(0),
        )?;
        let missing: bool = replica.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM deferred_ops) OR EXISTS (SELECT 1 FROM parked_ops)",
            [],
            |r| r.get(0),
        )?;
        // A gap that was passed goes on counting where an op of it may be missing.
        Ok(newer || waiting || missing || Engine::chain_wanted(replica)? > 0)
    }
}

fn note_failed(cause: &CoreError) {
    tracing::warn!(
        ev = "core.share.erase_failed",
        cause = %cause,
        "a removed file of a shared Stream could not be erased yet; it is tried again in an hour"
    );
}
