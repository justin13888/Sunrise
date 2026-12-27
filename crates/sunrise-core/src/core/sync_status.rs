//! What `Query::SyncStatus` answers: the live session's state, and what the
//! vault says beside it.

use super::{Core, CoreError};
use crate::engine::PinMemory;
use crate::events::{ForkedStream, SyncStatus};
use sunrise_domain::INBOX_STREAM_BYTES;

impl Core {
    /// The sync status now, with each stream it lists named.
    ///
    /// # Errors
    /// Storage failures.
    pub(super) fn current_sync_status(&self) -> Result<SyncStatus, CoreError> {
        // Outbox depth is DB truth (accurate offline and online); the live
        // session fields come from the driver's `SyncShared`.
        let (mut needs_update, other_gaps) = self.sync_shared.gap_fields();
        let mut relay_behind = self.sync_shared.relay_behind();
        let (outbox_pending, forked, chain) = {
            let db = self.db.lock();
            for stream in &mut needs_update {
                stream.name = stream_name(&db, &stream.stream_id, stream.granter_identity_id)?;
            }
            let n = sunrise_storage::Outbox::pending_count(&db).unwrap_or(0);
            let mut forked = Vec::new();
            for it in &mut relay_behind {
                it.name = stream_name(&db, &it.stream_id, None)?;
            }
            for stream_id in PinMemory::forked_streams(&db)? {
                forked.push(ForkedStream {
                    stream_id,
                    name: stream_name(&db, &stream_id, None)?,
                });
            }
            let chain = self.engine.chain_integrity(&db)?;
            (u32::try_from(n).unwrap_or(u32::MAX), forked, chain)
        };
        let (state, last_sync_ms, peer_devices) = self.sync_shared.status_fields();
        let (replay_applied, replay_remaining) = self.sync_shared.replay_fields();
        Ok(SyncStatus {
            state,
            outbox_pending,
            peer_devices,
            last_sync_ms,
            replay_applied,
            replay_remaining,
            needs_update,
            other_gaps,
            relay_keeps_files: self.sync_shared.relay_keeps_files(),
            forked,
            relay_behind,
            missing_ops: chain.wanted,
            skipped: chain.skipped,
        })
    }
}

/// The name `stream` has in this vault: the account's own Stream's, or the one
/// a held share gives it. The Inbox has no row, and is named as a search result
/// names it. `None` where the vault holds neither.
fn stream_name(
    db: &sunrise_storage::Db,
    stream_id: &[u8; 16],
    granter: Option<[u8; 16]>,
) -> Result<Option<String>, rusqlite::Error> {
    use rusqlite::OptionalExtension;
    match granter {
        None if *stream_id == INBOX_STREAM_BYTES => Ok(Some("Inbox".to_owned())),
        None => db
            .conn()
            .query_row(
                "SELECT name FROM streams WHERE stream_id = ?1",
                [&stream_id[..]],
                |r| r.get(0),
            )
            .optional(),
        Some(granter) => db
            .conn()
            .query_row(
                "SELECT name FROM held_share_keys
                 WHERE granter_identity_id = ?1 AND stream_id = ?2
                 ORDER BY epoch DESC LIMIT 1",
                [&granter[..], &stream_id[..]],
                |r| r.get(0),
            )
            .optional(),
    }
}
