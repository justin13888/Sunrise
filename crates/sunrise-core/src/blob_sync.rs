//! Moving attachment bytes in both directions, and what this device fetches
//! without being asked.
//!
//! [`crate::attach`] seals a file into this vault's blob store and submits the
//! metadata op. The op syncs like any other; the ciphertext goes to the relay
//! and comes back from it here, in two passes the sync driver runs beside the
//! session (`crate::sync_driver`):
//!
//! - [`up_pass`]: what is queued for upload (`crate::blob_upload`), after what
//!   has been removed or restored (`crate::blob_removal`), and then what the
//!   relay lost (`crate::blob_reupload`);
//! - [`down_pass`]: what somebody asked for (`crate::blob_fetch`), then what
//!   this device fetches unasked, then the attachments of Streams shared with
//!   this account.
//!
//! Every transfer goes a chunk at a time, holds one chunk in memory, and
//! resumes: `crate::blob_transfer` has the downloads' half of that and
//! `crate::blob_upload` the uploads'.
//!
//! # When the bytes are not there yet on the reading device
//!
//! The metadata op can arrive before the blob is committed. It is not parked
//! for that, as an op whose key has not arrived is: it applied cleanly, and
//! the row in `attachments` is durably there with the key, the chunk count and
//! the name the relay knows the blob by. The row *is* the record of what to
//! fetch, so the read side is a **query over the attachments table**, not a
//! queue ([`blobs_wanted`]): every live attachment that this device may fetch
//! unasked and whose blob its cache index does not hold. It covers every
//! attachment, so a device that has just joined a vault of thousands gets each
//! thumbnail in the end and not those of the newest few hundred.
//!
//! A blob the relay does not have costs a retry after a growing delay, kept in
//! memory: a second for one whose upload is about to finish, an hour for one
//! that never will.
//!
//! # Bounds
//!
//! | What | Bound | Where it comes from |
//! |---|---|---|
//! | Memory per transfer | one sealed chunk, 256 KiB plaintext | The frozen v1 blob format, under the relay's 1 MiB chunk ceiling. |
//! | Total size | 100 MB | `MAX_ATTACHMENT_BYTES`, refused by the attach before a byte is read, and equal to the relay's own ceiling. |
//! | Transfers at once | one each way | A backlog cannot monopolise the relay, and a long upload does not hold up a download. |
//! | Time between attempts at one upload | 5 s, doubling to an hour | `crate::blob_upload` |
//! | Attempts per upload | none | This device may hold the only copy of the file, so it never stops trying. |
//! | Unasked originals | [`AUTO_FETCH_MAX_BYTES`] | Larger ones wait for the Download button. |
//!
//! The upload queue itself needs no cap: a row is written only by this
//! device's own attach, only for bytes already on this disk, and the user is
//! bounded by their own storage.

use crate::blob_cache::{upsert_cached, AutoFetchPolicy, BlobRef};
use crate::blob_reupload::put_back_lost;
use crate::blob_transfer::{download, DownloadError, Downloaded, TransferDirection, Transferring};
use crate::blob_upload::upload_queued_blobs;
use crate::bytes::{hex_short, to16};
use crate::core::{Core, CoreError};
use crate::engine::read_attachment;
use sunrise_error::ErrorCode;
use sunrise_storage::BlobStore;
use sunrise_sync::{Transport, TransportError};

/// How many blobs one drain on the session's own transport fetches, and how
/// many shared ones or requests are read at a time.
pub(crate) const MAX_FETCHES_PER_DRAIN: usize = 4;

/// Largest attachment this device fetches without being asked.
///
/// `docs/02-domain/attachments.md` §Lazy fetch. Anything larger waits for the
/// Download button, which is [`Core::fetch_attachment`]. This is a bound on
/// what happens **unasked**, and on nothing else.
///
/// Public because it is the number a client draws its placeholder decision
/// from, and because `crates/sunrise-e2e` proves the over-threshold path
/// against it rather than against a copy.
pub const AUTO_FETCH_MAX_BYTES: u64 = 10 * 1024 * 1024;

/// One blob to fetch unasked, by the attachment that names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WantedBlob {
    attachment: [u8; 16],
    is_thumbnail: bool,
}

/// Every blob of a live attachment in `conn` that `policy` fetches unasked and
/// the cache index does not hold: thumbnails first, whatever their
/// attachment's size, then originals under [`AUTO_FETCH_MAX_BYTES`], each
/// newest first (ADR-0053 §3, §6).
///
/// An evicted original stays evicted until somebody opens it: fetching it back
/// unasked would undo the eviction on the next pass and hold the cache at its
/// limit by churning it (§5).
///
/// # Errors
/// Storage failures.
pub(crate) fn blobs_wanted(
    conn: &rusqlite::Connection,
    policy: AutoFetchPolicy,
) -> Result<Vec<WantedBlob>, CoreError> {
    let mut wanted = Vec::new();
    for (is_thumbnail, allowed, blob, condition) in [
        (
            true,
            policy.thumbnails,
            "a.thumbnail_blob_id",
            "a.thumbnail_blob_id IS NOT NULL",
        ),
        (
            false,
            policy.originals,
            "a.blob_id",
            "a.size_bytes <= ?1 AND length(a.ciphertext_hash) = 32",
        ),
    ] {
        if !allowed {
            continue;
        }
        let mut stmt = conn.prepare(&format!(
            "SELECT a.id FROM attachments a
             LEFT JOIN tasks t ON a.parent_kind = 'task' AND t.id = a.parent_id
             LEFT JOIN blob_cache c ON c.blob_id = {blob}
             WHERE a.deleted = 0 AND COALESCE(t.deleted, 0) = 0 AND ?1 >= 0 AND {condition}
               AND (c.blob_id IS NULL OR (c.complete = 0 AND c.evicted_at_ms IS NULL))
             ORDER BY a.created_at_ms DESC, a.id DESC"
        ))?;
        let ids = stmt
            .query_map(
                [i64::try_from(AUTO_FETCH_MAX_BYTES).unwrap_or(i64::MAX)],
                |r| r.get::<_, Vec<u8>>(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        wanted.extend(ids.iter().filter_map(|raw| {
            Some(WantedBlob {
                attachment: attachment_id(raw)?,
                is_thumbnail,
            })
        }));
    }
    Ok(wanted)
}

/// `wanted` as a blob to fetch, or `None` when there is nothing to do about it
/// after all: its attachment was removed since, no device ever uploaded it, or
/// `store` holds all of it and only the index did not say so, which is then
/// corrected.
///
/// # Errors
/// Storage or blob store failures.
pub(crate) fn blob_to_fetch(
    conn: &rusqlite::Connection,
    store: &BlobStore,
    wanted: &WantedBlob,
    now_ms: u64,
) -> Result<Option<BlobRef>, CoreError> {
    let Some(att) = read_attachment(conn, &wanted.attachment)?.filter(|a| !a.deleted) else {
        return Ok(None);
    };
    let blob = if wanted.is_thumbnail {
        BlobRef::thumbnail(&att)
    } else {
        att.is_fetchable().then(|| BlobRef::original(&att))
    };
    let Some(blob) = blob else {
        return Ok(None);
    };
    if store.has_all(&blob.blob_id, blob.chunk_count)? {
        upsert_cached(conn, &blob, i64::try_from(now_ms).unwrap_or(i64::MAX), true)?;
        return Ok(None);
    }
    Ok(Some(blob))
}

/// An `attachments.id` read through [`to16`], or `None`, with a warning, for a
/// row whose id is not 16 bytes: padding it would look up some other
/// attachment's id, or one that never existed.
fn attachment_id(raw: &[u8]) -> Option<[u8; 16]> {
    let id = to16(raw);
    if id.is_none() {
        tracing::warn!(
            ev = "sync.blob.fetch_row_corrupt",
            n_bytes = raw.len(),
            "an attachment row's id is not 16 bytes; its bytes are not fetched"
        );
    }
    id
}

impl Core {
    /// The blobs this device may fetch unasked on the network it is on now.
    ///
    /// # Errors
    /// Storage failures.
    fn unasked_blobs(&self) -> Result<Vec<WantedBlob>, CoreError> {
        let policy = self.current_auto_fetch_policy();
        blobs_wanted(self.db().conn(), policy)
    }

    /// `wanted` as a blob to fetch now, if it still is one and is not waiting
    /// to be asked for again.
    fn unasked_blob_due(&self, wanted: &WantedBlob) -> Result<Option<BlobRef>, CoreError> {
        // Read again for each: the network can change in the middle of a pass
        // over a new device's thousand thumbnails.
        let policy = self.current_auto_fetch_policy();
        let allowed = if wanted.is_thumbnail {
            policy.thumbnails
        } else {
            policy.originals
        };
        if !allowed {
            return Ok(None);
        }
        let now_ms = self.now_ms();
        let store = self.blob_store()?;
        let blob = blob_to_fetch(self.db().conn(), &store, wanted, now_ms)?;
        Ok(blob.filter(|b| self.transfers().retry_due(&b.blob_id, now_ms)))
    }
}

/// Every blob the next [`down_pass`] would fetch unasked.
#[cfg(test)]
pub(crate) fn awaiting_bytes(core: &Core) -> Vec<BlobRef> {
    core.unasked_blobs()
        .expect("query")
        .iter()
        .filter_map(|w| core.unasked_blob_due(w).expect("look"))
        .collect()
}

/// Both passes on the session's own transport, a bounded number of blobs each:
/// what a transport with no second connection does between two frames.
pub(crate) async fn drain<T: Transport + ?Sized>(core: &Core, transport: &mut T) {
    // Like [`crate::relay_intents::drain`], a [`TransportError::Unsupported`]
    // transport ends the drain without counting an attempt: the in-process
    // loopbacks carry the op stream and nothing else, and charging them would
    // delay the next try for a failure no wait can clear.
    put_back_lost(core, transport).await;
    if crate::blob_removal::settle_removals(core, transport)
        .await
        .is_err()
        || upload_queued_blobs(core, transport).await.is_err()
        || crate::blob_fetch::drain_requested(core, transport)
            .await
            .is_err()
        || fetch_unasked(core, transport, MAX_FETCHES_PER_DRAIN)
            .await
            .is_err()
    {
        return;
    }
    let _ = fetch_shared_blobs(core, transport).await;
}

/// Settle what was removed, then upload everything that is due, and after it
/// what the relay lost.
///
/// `Err(())`, here and below, means the transport has no blob API.
pub(crate) async fn up_pass<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
) -> Result<(), ()> {
    crate::blob_removal::settle_removals(core, transport).await?;
    loop {
        while upload_queued_blobs(core, transport).await? {}
        if !put_back_lost(core, transport).await {
            return Ok(());
        }
    }
}

/// Fetch everything that is due: requested, unasked, shared.
pub(crate) async fn down_pass<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
) -> Result<(), ()> {
    crate::blob_fetch::drain_requested(core, transport).await?;
    fetch_unasked(core, transport, usize::MAX).await?;
    while fetch_shared_blobs(core, transport).await? {}
    Ok(())
}

/// Whether trying the next blob would meet the same failure: the link is down,
/// a gateway cannot reach the relay, or the relay is limiting this account, none
/// of which is about one blob.
fn ends_the_pass(e: &TransportError) -> bool {
    match e {
        TransportError::Server { code, .. } => [
            ErrorCode::RateLimited.as_str(),
            ErrorCode::SyncNetworkUnavailable.as_str(),
        ]
        .contains(code),
        _ => true,
    }
}

/// Fetch up to `limit` of the blobs this device wants and nobody asked for.
/// Whatever somebody does ask for meanwhile goes first.
async fn fetch_unasked<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    limit: usize,
) -> Result<(), ()> {
    let Ok(wanted) = core.unasked_blobs() else {
        return Ok(());
    };
    let mut fetched = 0;
    for wanted in wanted {
        if fetched >= limit {
            break;
        }
        let Ok(Some(blob)) = core.unasked_blob_due(&wanted) else {
            continue;
        };
        if fetched > 0 {
            crate::blob_fetch::drain_requested(core, transport).await?;
        }
        fetched += 1;
        if !fetch_one_unasked(core, transport, &blob).await? {
            break;
        }
    }
    Ok(())
}

/// Fetch `blob`, and say whether the pass should go on to the next.
async fn fetch_one_unasked<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    blob: &BlobRef,
) -> Result<bool, ()> {
    let Ok(store) = core.blob_store() else {
        return Ok(false);
    };
    let _ = core.note_blob_arriving(blob);
    let fetched = {
        let progress = Transferring::start(
            core,
            blob.blob_id,
            (!blob.is_thumbnail).then_some(blob.attachment),
            blob.size_bytes,
            TransferDirection::Download,
        );
        let fetched = download(transport, &store, blob, None, |n| progress.at(n)).await;
        // Before `progress` goes: its going is what tells clients to look
        // again, and the index is part of what they see.
        if matches!(fetched, Ok(Downloaded::Complete)) {
            let _ = core.note_blob_cached(blob);
            let _ = core.clear_lost_blob(&blob.blob_id);
            core.transfers().retry_clear(&blob.blob_id);
        } else {
            let _ = core.note_blob_not_arrived(blob);
            core.transfers().retry_later(blob.blob_id, core.now_ms());
        }
        fetched
    };
    match fetched {
        Ok(Downloaded::Complete) => tracing::info!(
            ev = "sync.blob.fetched",
            blob_h = hex_short(&blob.blob_id),
            "an attachment created on another device is now readable here"
        ),
        // Not committed yet, or not this account's.
        Ok(Downloaded::Absent) => {}
        Ok(Downloaded::Rejected) => tracing::warn!(
            ev = "sync.blob.fetch_rejected",
            err_code = "SYNC_OP_INVALID",
            err_kind = "user",
            retryable = true,
            blob_h = hex_short(&blob.blob_id),
            "the relay returned bytes that are not this attachment's; they were not stored"
        ),
        Err(DownloadError::Store(e)) => tracing::warn!(
            ev = "sync.blob.fetch_not_stored",
            blob_h = hex_short(&blob.blob_id),
            cause = %e,
            "an attachment's bytes arrived and could not be written locally"
        ),
        Err(DownloadError::Transport(TransportError::Unsupported)) => return Err(()),
        Err(DownloadError::Transport(e)) => {
            tracing::warn!(
                ev = "sync.blob.fetch_failed",
                err_code = "SYNC_NETWORK_UNAVAILABLE",
                err_kind = "transient",
                retryable = true,
                blob_h = hex_short(&blob.blob_id),
                cause = %e,
                "an attachment's bytes could not be fetched; it stays unreadable here"
            );
            return Ok(!ends_the_pass(&e));
        }
    }
    Ok(true)
}

/// Fetch a few of the attachments Streams shared with this account name,
/// through each share's relay grant (ADR-0074), into the share's own blob
/// store. A grant the relay no longer holds in force is the subscribe path's
/// to record, so here it is a failed fetch like any other.
///
/// `Ok(true)` when there may be more.
async fn fetch_shared_blobs<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
) -> Result<bool, ()> {
    let Ok(wanted) = core.shared_blobs_awaiting_bytes(MAX_FETCHES_PER_DRAIN) else {
        return Ok(false);
    };
    let any = !wanted.is_empty();
    for shared in wanted {
        let blob = &shared.blob;
        let Ok(store) = core.shared_blob_store(shared.share) else {
            return Ok(false);
        };
        let fetched = download(transport, &store, blob, Some(&shared.grant), |_| {}).await;
        // The index is what keeps the next read from finding it again, so one
        // that could not be written ends the pass.
        if matches!(fetched, Ok(Downloaded::Complete)) {
            core.transfers().retry_clear(&blob.blob_id);
            if core.note_shared_blob_cached(&shared).is_err() {
                return Ok(false);
            }
        } else {
            core.transfers().retry_later(blob.blob_id, core.now_ms());
        }
        match fetched {
            Ok(Downloaded::Complete) => tracing::info!(
                ev = "sync.share.blob_fetched",
                stream_h = hex_short(&shared.share.1),
                blob_h = hex_short(&blob.blob_id),
                "an attachment of a Stream shared with this account is now readable here"
            ),
            Ok(Downloaded::Absent) => {}
            Ok(Downloaded::Rejected) => tracing::warn!(
                ev = "sync.share.blob_fetch_rejected",
                err_code = "SYNC_OP_INVALID",
                err_kind = "user",
                retryable = true,
                stream_h = hex_short(&shared.share.1),
                blob_h = hex_short(&blob.blob_id),
                "the relay returned bytes that are not this shared attachment's; they were not stored"
            ),
            Err(DownloadError::Store(e)) => tracing::warn!(
                ev = "sync.share.blob_fetch_not_stored",
                stream_h = hex_short(&shared.share.1),
                blob_h = hex_short(&blob.blob_id),
                cause = %e,
                "a shared attachment's bytes arrived and could not be written locally"
            ),
            Err(DownloadError::Transport(TransportError::Unsupported)) => return Err(()),
            Err(DownloadError::Transport(e)) => {
                tracing::warn!(
                    ev = "sync.share.blob_fetch_failed",
                    err_code = "SYNC_NETWORK_UNAVAILABLE",
                    err_kind = "transient",
                    retryable = true,
                    stream_h = hex_short(&shared.share.1),
                    blob_h = hex_short(&blob.blob_id),
                    cause = %e,
                    "a shared attachment's bytes could not be fetched; a later pass tries again"
                );
                if ends_the_pass(&e) {
                    return Ok(false);
                }
            }
        }
    }
    Ok(any)
}

#[cfg(test)]
mod tests;
