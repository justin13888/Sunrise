//! Uploading again the files the relay lost
//! ([ADR-0086](../../../docs/11-adr/0086-a-device-gives-a-relay-back-what-it-lost.md) §7).
//!
//! A relay put back from a backup, or one whose blob store lost something, has
//! the ops that name a file and not its bytes. A device that has the file asks
//! ([`Transport::blobs_missing`]) and uploads what the relay says it lacks,
//! through the ordinary queue (`crate::blob_upload`), so within the ordinary
//! limits.
//!
//! # When it asks
//!
//! Once after it starts, once a day, and whenever a session finds the relay's log
//! behind (`crate::snapshot_sync::rollback`), which is what a restore looks like
//! from here. It asks about the files it holds whole that something live still
//! names. A removed file is `crate::blob_removal`'s.
//!
//! # Who uploads
//!
//! Several devices may have the file, and none hears from the others. So each
//! waits its turn: the device that attached it none, and the others 30 seconds
//! more for each device that comes before them in an order drawn from the file
//! and the device ([`turn_ms`]), two minutes at the most. Whoever's turn it is
//! asks once more, right before the file is queued, and finds that another device
//! has done it. Two may still overlap over one large file. The relay keeps one
//! copy then, and the other upload was in vain.
//!
//! A turn is kept in memory only. A device that stops before it asks anew when it
//! starts.

use std::collections::BTreeMap;

use parking_lot::Mutex;
use rusqlite::Connection;
use sunrise_sync::{SyncState, Transport, TransportError};

use crate::blob_cache::AutoFetchPolicy;
use crate::blob_removal::{live_blob, LIVE_FROM};
use crate::blob_upload::{queue_upload, MAX_UPLOADS_PER_DRAIN};
use crate::bytes::to16;
use crate::core::{Core, CoreError};

/// How often a device asks a relay that never seemed behind.
const ASK_EVERY_MS: u64 = 24 * 60 * 60 * 1_000;

/// How long it waits after a question that failed.
const ASK_AGAIN_MS: u64 = 5 * 60 * 1_000;

/// How long a file waits for each device that comes first.
const TURN_MS: u64 = 30_000;

/// The longest it waits for all of them.
const TURNS_MAX_MS: u64 = 4 * TURN_MS;

/// How long a file waits that this network or a full queue holds back.
const HELD_BACK_MS: u64 = 60_000;

/// The most blobs asked about in one request.
const ASKED_AT_ONCE: usize = 128;

/// What this device knows of the relay's files.
#[derive(Debug, Default)]
pub(crate) struct RelayFiles(Mutex<State>);

#[derive(Debug, Default)]
struct State {
    /// When to ask next; `None` is now.
    ask_at_ms: Option<u64>,
    /// The blobs the relay lacks, and when it is this device's turn at each.
    lost: BTreeMap<[u8; 16], u64>,
}

/// Whether `at_ms` has come. One further off than anything is ever put is a clock
/// that was set back.
const fn has_come(at_ms: u64, now_ms: u64) -> bool {
    at_ms <= now_ms || at_ms - now_ms > ASK_EVERY_MS
}

impl RelayFiles {
    /// The relay lost something: ask about the files as well.
    pub(crate) fn ask_now(&self) {
        self.0.lock().ask_at_ms = None;
    }

    /// How long until there is something to do.
    pub(crate) fn next_ms(&self, now_ms: u64) -> u64 {
        let state = self.0.lock();
        let ask = state.ask_at_ms.unwrap_or(now_ms);
        let next = state.lost.values().copied().fold(ask, u64::min);
        if has_come(next, now_ms) {
            0
        } else {
            next - now_ms
        }
    }

    fn is_due(&self, now_ms: u64) -> bool {
        let state = self.0.lock();
        state.ask_at_ms.is_none_or(|at| has_come(at, now_ms))
    }

    fn ask_at(&self, at_ms: u64) {
        self.0.lock().ask_at_ms = Some(at_ms);
    }

    /// The blobs whose turn it is, the first few.
    fn turn_of(&self, now_ms: u64) -> Vec<[u8; 16]> {
        let state = self.0.lock();
        let due = state.lost.iter().filter(|(_, at)| has_come(**at, now_ms));
        due.map(|(id, _)| *id).take(MAX_UPLOADS_PER_DRAIN).collect()
    }

    fn put_off(&self, blobs: &[[u8; 16]], at_ms: u64) {
        let mut state = self.0.lock();
        for blob in blobs {
            state.lost.insert(*blob, at_ms);
        }
    }

    fn forget(&self, blobs: &[[u8; 16]]) {
        let mut state = self.0.lock();
        for blob in blobs {
            state.lost.remove(blob);
        }
    }
}

/// Ask what the relay lost if that is due, and queue the files whose turn it is.
/// Returns whether any was queued.
pub(crate) async fn put_back_lost<T: Transport + ?Sized>(core: &Core, transport: &mut T) -> bool {
    // Before that, a removal another device made may not have been read.
    if core.sync_state() != SyncState::Live {
        return false;
    }
    let files = core.relay_files();
    let answer = async {
        if files.is_due(core.now_ms()) {
            find_lost(core, transport).await?;
        }
        queue_those_due(core, transport).await
    };
    match answer.await {
        Ok(queued) => queued,
        Err(e) => {
            // A relay from before the question keeps what it has, as ever.
            let wait = if matches!(e, TransportError::Unsupported) {
                ASK_EVERY_MS
            } else {
                tracing::debug!(
                    ev = "sync.blob.lost_unknown",
                    cause = %e,
                    "the relay did not say which files it lacks; it is asked again"
                );
                ASK_AGAIN_MS
            };
            let at_ms = core.now_ms().saturating_add(wait);
            files.ask_at(at_ms);
            files.put_off(&files.turn_of(core.now_ms()), at_ms);
            false
        }
    }
}

fn local(e: &CoreError) -> TransportError {
    TransportError::Protocol(e.to_string())
}

async fn find_lost<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
) -> Result<(), TransportError> {
    let held = files_held(core.db().conn()).map_err(|e| local(&e))?;
    let mut lost = Vec::new();
    for asked in held.chunks(ASKED_AT_ONCE) {
        lost.extend(missing_of(transport, asked).await?);
    }
    let now_ms = core.now_ms();
    if !lost.is_empty() {
        tracing::warn!(
            ev = "sync.blob.relay_lost",
            n_total = lost.len(),
            "the relay lacks files this device has; they are uploaded again"
        );
    }
    let me = core.device_id();
    let turns: BTreeMap<_, _> = {
        let db = core.db();
        let devices = current_devices(db.conn()).map_err(|e| local(&e.into()))?;
        let turn = |file: &Held| now_ms.saturating_add(turn_ms(file, &me, &devices));
        lost.iter().map(|file| (file.blob, turn(file))).collect()
    };
    let mut state = core.relay_files().0.lock();
    state.lost = turns;
    state.ask_at_ms = Some(now_ms.saturating_add(ASK_EVERY_MS));
    Ok(())
}

async fn missing_of<T: Transport + ?Sized>(
    transport: &mut T,
    asked: &[Held],
) -> Result<Vec<Held>, TransportError> {
    let ids: Vec<[u8; 16]> = asked.iter().map(|file| file.relay_id).collect();
    let missing = transport.blobs_missing(&ids).await?;
    let lacks = |file: &&Held| missing.contains(&file.relay_id);
    Ok(asked.iter().filter(lacks).copied().collect())
}

async fn queue_those_due<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
) -> Result<bool, TransportError> {
    let files = core.relay_files();
    let now_ms = core.now_ms();
    let due = files.turn_of(now_ms);
    if due.is_empty() {
        return Ok(false);
    }
    // No more than a few at a time, so that the other devices find their turn,
    // and none in front of what this device alone has.
    // One the relay refuses waits up to an hour between tries and is never given
    // up, so only those that are due count.
    let due_already = core.pending_blob_uploads().map_err(|e| local(&e))?;
    let full = due_already.len() >= MAX_UPLOADS_PER_DRAIN;
    let policy = core.current_auto_fetch_policy();
    let (now, later): (Vec<_>, Vec<_>) = {
        let held = files_held(core.db().conn()).map_err(|e| local(&e))?;
        let held = held.into_iter().filter(|file| due.contains(&file.blob));
        held.partition(|file| !full && file.may_go(policy))
    };
    // What is in neither was removed, evicted or queued since.
    files.forget(&due);
    let later: Vec<_> = later.iter().map(|file| file.blob).collect();
    files.put_off(&later, now_ms.saturating_add(HELD_BACK_MS));
    if now.is_empty() {
        return Ok(false);
    }
    let still = match missing_of(transport, &now).await {
        Ok(still) => still,
        Err(e) => {
            let now: Vec<_> = now.iter().map(|file| file.blob).collect();
            files.put_off(&now, now_ms);
            return Err(e);
        }
    };
    let mut queued = false;
    for file in still {
        queued |= core.queue_lost(&file.blob).map_err(|e| local(&e))?;
    }
    Ok(queued)
}

/// A blob this device holds whole and something live names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Held {
    blob: [u8; 16],
    /// What the relay knows it by.
    relay_id: [u8; 16],
    /// The device that last wrote the attachment, which is the one that attached
    /// it unless it was edited since.
    by: Option<[u8; 16]>,
    is_thumbnail: bool,
}

impl Held {
    /// Whether this device would fetch it unasked on the network it is on, which
    /// is what may be sent on it unasked as well.
    const fn may_go(&self, policy: AutoFetchPolicy) -> bool {
        if self.is_thumbnail {
            policy.thumbnails
        } else {
            policy.originals
        }
    }
}

/// Every [`Held`] of the vault that is not queued for upload.
fn files_held(conn: &Connection) -> Result<Vec<Held>, CoreError> {
    let mut out = Vec::new();
    for (is_thumbnail, blob, hash) in [
        (false, "a.blob_id", "a.ciphertext_hash"),
        (true, "a.thumbnail_blob_id", "a.thumbnail_ciphertext_hash"),
    ] {
        let mut stmt = conn.prepare(&format!(
            "SELECT DISTINCT {blob}, substr({hash}, 1, 16), a.lww_device {LIVE_FROM}
             AND length({hash}) = 32 AND {hash} <> zeroblob(32)
             AND EXISTS (SELECT 1 FROM blob_cache c
                         WHERE c.blob_id = {blob} AND c.complete = 1 AND c.evicted_at_ms IS NULL)
             AND NOT EXISTS (SELECT 1 FROM blob_uploads u WHERE u.blob_id = {blob})"
        ))?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let id = |i| {
                Ok::<_, rusqlite::Error>(r.get::<_, Option<Vec<u8>>>(i)?.and_then(|b| to16(&b)))
            };
            if let (Some(blob), Some(relay_id)) = (id(0)?, id(1)?) {
                out.push(Held {
                    blob,
                    relay_id,
                    by: id(2)?,
                    is_thumbnail,
                });
            }
        }
    }
    Ok(out)
}

/// The account's devices that are not revoked.
fn current_devices(conn: &Connection) -> rusqlite::Result<Vec<[u8; 16]>> {
    let mut stmt = conn.prepare(
        "SELECT d.device_id FROM devices d
         WHERE NOT EXISTS (SELECT 1 FROM device_revocations r WHERE r.device_id = d.device_id)",
    )?;
    let ids = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0))?;
    ids.filter_map(|id| id.map(|id| to16(&id)).transpose())
        .collect()
}

/// How long the device `me` leaves `file` to the others: see the module docs.
fn turn_ms(file: &Held, me: &[u8; 16], devices: &[[u8; 16]]) -> u64 {
    if file.by == Some(*me) {
        return 0;
    }
    let place = |device: &[u8; 16]| *blake3::hash(&[file.blob, *device].concat()).as_bytes();
    let mine = place(me);
    let first = devices
        .iter()
        .filter(|d| *d != me && (file.by == Some(**d) || place(d) < mine))
        .count();
    TURN_MS
        .saturating_mul(u64::try_from(first).unwrap_or(u64::MAX))
        .min(TURNS_MAX_MS)
}

impl Core {
    /// Queue `blob` for upload if this device has it whole and something live
    /// names it.
    fn queue_lost(&self, blob: &[u8; 16]) -> Result<bool, CoreError> {
        let now_ms = i64::try_from(self.now_ms()).unwrap_or(i64::MAX);
        let store = self.blob_store()?;
        let db = self.db();
        let Some((att, blob)) = live_blob(db.conn(), blob)? else {
            return Ok(false);
        };
        if !store.has_all(&blob.blob_id, blob.chunk_count)? {
            return Ok(false);
        }
        let hash = if blob.is_thumbnail {
            att.thumbnail_ciphertext_hash.unwrap_or_default()
        } else {
            att.ciphertext_hash
        };
        queue_upload(db.conn(), att.parent, &blob, &hash, now_ms)?;
        Ok(true)
    }

    /// How many uploads are queued, due or not.
    #[cfg(test)]
    fn uploads_queued(&self) -> Result<usize, CoreError> {
        let count = "SELECT COUNT(*) FROM blob_uploads";
        let n: i64 = self.db().conn().query_row(count, [], |r| r.get(0))?;
        Ok(usize::try_from(n).unwrap_or(usize::MAX))
    }
}

#[cfg(test)]
mod tests;
