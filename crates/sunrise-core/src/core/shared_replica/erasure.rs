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
//! lacks. A share that is no longer read, because it expired or the owner ended
//! it, is as current as it will ever be. Its removed files go too.

use super::{held_shares, load_reader, ShareKey};
use crate::blob_removal::erase_shared_copies;
use crate::core::{Core, CoreError};
use rusqlite::params;
use sunrise_storage::Db;

impl Core {
    /// Look, once an hour, at the files in every share's blob store, and erase
    /// those that were removed 30 days ago. One share that cannot be looked at
    /// holds up no other.
    pub(crate) fn erase_removed_shared_files(&self) {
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
            if let Err(e) = self.erase_removed_files_of(key, now_ms) {
                note_failed(&e);
            }
        }
    }

    fn erase_removed_files_of(&self, key: ShareKey, now_ms: i64) -> Result<(), CoreError> {
        if !self.replica_path(key).exists() || !self.shared_blob_dir(key).exists() {
            return Ok(());
        }
        let store = self.shared_blob_store(key)?;
        // The locks are held until the bytes are gone, so that no restore can
        // come in between.
        let db = self.db.lock();
        let mut replicas = self.shared_replicas.lock();
        let replica = self.share_replica(&db, &mut replicas, key)?;
        if self.is_read(&db, key)? && self.is_behind(&db, replica, key)? {
            return Ok(());
        }
        erase_shared_copies(replica, &store, now_ms)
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
            "SELECT EXISTS (SELECT 1 FROM deferred_ops) OR EXISTS (SELECT 1 FROM parked_ops)
                 OR EXISTS (SELECT 1 FROM chain_expected) OR EXISTS (SELECT 1 FROM chain_claims)",
            [],
            |r| r.get(0),
        )?;
        Ok(newer || waiting || missing)
    }
}

fn note_failed(cause: &CoreError) {
    tracing::warn!(
        ev = "core.share.erase_failed",
        cause = %cause,
        "a removed file of a shared Stream could not be erased yet; it is tried again in an hour"
    );
}
