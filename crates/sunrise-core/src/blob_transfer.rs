//! One blob, a chunk at a time: what every download does, and what a client
//! can be told while a transfer runs.
//!
//! [`download`] is the only code that turns a relay's chunks into a blob in a
//! store, for the attachments somebody asked for, the ones fetched unasked and
//! the ones a share names. It holds one chunk in memory, whatever the file's
//! size, and it resumes: a chunk is written as soon as its AEAD tag shows it
//! is this blob's, so an attempt that ends early leaves chunks the next one
//! does not ask for again.
//!
//! The last chunk is the exception. The whole-file hash the attachment claims
//! is known only once every chunk has been read, so the last one is written
//! after that check and not before: a store that holds every chunk of a blob
//! holds the file its author sealed.
//!
//! [`TransferSignals`] is the live half: how far each running transfer is,
//! and the wakes and the settled mark of the lanes that run them
//! (`crate::sync_driver`). None of it is stored, because none of it outlives
//! the process.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use parking_lot::Mutex;
use sunrise_crypto::blob_chunk::{open_chunk, ContentHasher, CHUNK_PLAINTEXT_LEN};
use sunrise_error::ErrorCode;
use sunrise_id::EntityRef;
use sunrise_storage::{BlobStore, BlobStoreError};
use sunrise_sync::{BlobChunk, Transport, TransportError};
use tokio::sync::watch;

use crate::blob_cache::BlobRef;
use crate::core::Core;
use crate::events::DomainEvent;

/// The longest one attempt spends waiting out rate limits, however the relay
/// divides it between chunks. Whatever is left then resumes on the next
/// attempt, so this decides how often a slow transfer is logged and not
/// whether it ends.
pub(crate) const RATE_LIMIT_WAIT_TOTAL: Duration = Duration::from_secs(60);

/// The most [`read_record`] assembles in memory: the largest blob a relay
/// commits.
const MAX_RECORD_BYTES: usize = 100 * 1024 * 1024;

/// Which way a transfer goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferDirection {
    /// From this device to the relay.
    Upload,
    /// From the relay to this device.
    Download,
}

/// How far one attachment's running transfer is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttachmentTransfer {
    /// The attachment.
    pub attachment: EntityRef,
    /// Which way its bytes are going.
    pub direction: TransferDirection,
    /// Bytes of the file that have arrived where they are going, those an
    /// earlier attempt left there included.
    pub done_bytes: u64,
    /// The file's size.
    pub total_bytes: u64,
}

/// The two lanes transfers run in, so that a long upload does not hold up a
/// download somebody is watching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lane {
    /// Queued uploads and the erasure of removed files.
    Up,
    /// Requested, unasked and shared downloads.
    Down,
}

/// How many times the lanes have been asked for a pass, and the last such ask
/// each has finished a pass for.
#[derive(Debug, Clone, Copy, Default)]
struct Passes {
    /// Whether lanes have ever run, which is whether an ask will be answered.
    lanes: bool,
    asked: u64,
    up: u64,
    down: u64,
}

/// When a blob the relay did not have may be asked for again.
#[derive(Debug, Clone, Copy)]
struct Retry {
    attempts: u32,
    due_ms: u64,
}

/// The wait before a blob the relay did not have is asked for again, doubled
/// each time up to [`UNASKED_RETRY_MAX_MS`].
const UNASKED_RETRY_BASE_MS: u64 = 1_000;

/// The longest such wait. A blob no device ever uploaded costs one request an
/// hour, and one whose upload is still running is found within seconds.
const UNASKED_RETRY_MAX_MS: u64 = 60 * 60 * 1_000;

/// The live state of attachment transfers. On [`Core`], shared with the driver
/// task, and outliving any one session.
#[derive(Debug)]
pub(crate) struct TransferSignals {
    active: Mutex<HashMap<EntityRef, AttachmentTransfer>>,
    /// Every blob a transfer is running for, thumbnails included.
    moving: Mutex<HashSet<[u8; 16]>>,
    passes: watch::Sender<Passes>,
    retries: Mutex<HashMap<[u8; 16], Retry>>,
}

impl Default for TransferSignals {
    fn default() -> Self {
        Self {
            active: Mutex::new(HashMap::new()),
            moving: Mutex::new(HashSet::new()),
            passes: watch::Sender::new(Passes::default()),
            retries: Mutex::new(HashMap::new()),
        }
    }
}

impl TransferSignals {
    /// A session has started lanes: ask them for their first pass.
    pub(crate) fn lanes_opened(&self) {
        self.passes.send_modify(|p| {
            p.lanes = true;
            p.asked += 1;
        });
    }

    /// Ask both lanes for a pass, if this driver's sessions have any.
    pub(crate) fn wake(&self) {
        self.passes.send_if_modified(|p| {
            p.asked += u64::from(p.lanes);
            p.lanes
        });
    }

    /// The newest ask, to hand back to [`Self::finished`] after a pass.
    pub(crate) fn asked(&self) -> u64 {
        self.passes.borrow().asked
    }

    /// `lane` has done a pass that began after ask `asked`.
    pub(crate) fn finished(&self, lane: Lane, asked: u64) {
        self.passes.send_modify(|p| match lane {
            Lane::Up => p.up = asked,
            Lane::Down => p.down = asked,
        });
    }

    /// Wait for an ask newer than `asked`.
    pub(crate) async fn asked_since(&self, asked: u64) {
        let mut rx = self.passes.subscribe();
        // The sender is `self`, so the wait cannot end because it closed.
        let _ = rx.wait_for(|p| p.asked > asked).await;
    }

    /// Wait until both lanes have done a pass for every ask made so far.
    async fn settled(&self) {
        let mut rx = self.passes.subscribe();
        let _ = rx.wait_for(|p| p.up >= p.asked && p.down >= p.asked).await;
    }

    fn all(&self) -> Vec<AttachmentTransfer> {
        self.active.lock().values().copied().collect()
    }

    /// Whether a transfer of `blob_id` is running.
    pub(crate) fn is_moving(&self, blob_id: &[u8; 16]) -> bool {
        self.moving.lock().contains(blob_id)
    }

    /// Whether an unasked fetch of `blob_id` is due at `now_ms`.
    pub(crate) fn retry_due(&self, blob_id: &[u8; 16], now_ms: u64) -> bool {
        self.retries
            .lock()
            .get(blob_id)
            .is_none_or(|r| now_ms >= r.due_ms || r.due_ms - now_ms > UNASKED_RETRY_MAX_MS)
    }

    /// An unasked fetch of `blob_id` brought nothing: ask again later.
    pub(crate) fn retry_later(&self, blob_id: [u8; 16], now_ms: u64) {
        let mut retries = self.retries.lock();
        let attempts = retries.get(&blob_id).map_or(1, |r| r.attempts + 1);
        let wait = (UNASKED_RETRY_BASE_MS << (attempts - 1).min(16)).min(UNASKED_RETRY_MAX_MS);
        retries.insert(
            blob_id,
            Retry {
                attempts,
                due_ms: now_ms.saturating_add(wait),
            },
        );
    }

    /// Forget the failures of `blob_id`.
    pub(crate) fn retry_clear(&self, blob_id: &[u8; 16]) {
        self.retries.lock().remove(blob_id);
    }

    /// How long until an unasked fetch is next due, if any waits. One due
    /// already is not waiting: the pass that just ran either took it up or no
    /// longer wants it.
    pub(crate) fn next_retry_ms(&self, now_ms: u64) -> Option<u64> {
        self.retries
            .lock()
            .values()
            .filter_map(|r| r.due_ms.checked_sub(now_ms).filter(|ms| *ms > 0))
            .min()
    }
}

/// A running transfer, visible to clients for as long as this is held.
///
/// It is listed from the first [`Self::at`], so one that resumes is never shown
/// starting over. Clients are told then and when it ends, and read how far it
/// is themselves: an event per chunk would be hundreds for one file.
#[derive(Debug)]
pub(crate) struct Transferring<'a> {
    core: &'a Core,
    blob_id: [u8; 16],
    id: Option<EntityRef>,
    total_bytes: u64,
    direction: TransferDirection,
}

impl<'a> Transferring<'a> {
    /// `id` is `None` for a thumbnail, whose transfer nobody watches.
    pub(crate) fn start(
        core: &'a Core,
        blob_id: [u8; 16],
        id: Option<EntityRef>,
        total_bytes: u64,
        direction: TransferDirection,
    ) -> Self {
        core.transfers().moving.lock().insert(blob_id);
        Self {
            core,
            blob_id,
            id,
            total_bytes,
            direction,
        }
    }

    /// `chunks` of the blob's chunks are where they are going.
    pub(crate) fn at(&self, chunks: u32) {
        let Some(id) = self.id else { return };
        let now = AttachmentTransfer {
            attachment: id,
            direction: self.direction,
            done_bytes: (u64::from(chunks) * CHUNK_PLAINTEXT_LEN as u64).min(self.total_bytes),
            total_bytes: self.total_bytes,
        };
        if self
            .core
            .transfers()
            .active
            .lock()
            .insert(id, now)
            .is_none()
        {
            self.core.publish_change(DomainEvent::Updated(id));
        }
    }
}

impl Drop for Transferring<'_> {
    fn drop(&mut self) {
        self.core.transfers().moving.lock().remove(&self.blob_id);
        if let Some(id) = self.id {
            self.core.transfers().active.lock().remove(&id);
            self.core.publish_change(DomainEvent::Updated(id));
        }
    }
}

impl Core {
    /// Every attachment transfer running now, in no order.
    ///
    /// [`crate::DomainEvent::Updated`] names an attachment when its transfer
    /// starts and when it ends; between the two a client that draws progress
    /// reads this as often as it draws. Thumbnails are not listed.
    #[must_use]
    pub fn attachment_transfers(&self) -> Vec<AttachmentTransfer> {
        self.transfers().all()
    }

    /// Wait until the sync session has tried every transfer due when this was
    /// called.
    ///
    /// Transfers run beside the session, so `Live` does not say they are done.
    /// A caller that syncs once and exits waits here after `Live`, or it cuts
    /// off the upload it was run for. It returns at once when nothing was ever
    /// asked for. A transfer the relay refused counts as tried.
    pub async fn attachment_transfers_settled(&self) {
        self.transfers().settled().await;
    }
}

/// How a download that did not fail ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Downloaded {
    /// Every chunk is in the store and the whole is the file's content hash.
    Complete,
    /// The relay holds no such blob.
    Absent,
    /// The relay's bytes are not this blob's.
    Rejected,
}

/// What stopped a download.
#[derive(Debug, thiserror::Error)]
pub(crate) enum DownloadError {
    #[error(transparent)]
    Transport(#[from] TransportError),
    #[error(transparent)]
    Store(#[from] BlobStoreError),
}

/// Bring `store` to hold all of `blob`, asking the relay only for the chunks
/// it does not hold. `progress` is told how many it holds, first before
/// anything is asked and then after each that arrives.
///
/// Dropping the future loses at most the chunk in flight.
pub(crate) async fn download<T: Transport + ?Sized>(
    transport: &mut T,
    store: &BlobStore,
    blob: &BlobRef,
    grant: Option<&[u8; 16]>,
    progress: impl Fn(u32) + Send,
) -> Result<Downloaded, DownloadError> {
    let mut patience = RATE_LIMIT_WAIT_TOTAL;
    let mut content = ContentHasher::new();
    let open = |idx: u32, sealed: &[u8]| {
        open_chunk(&blob.blob_key, &blob.blob_id, idx, blob.chunk_count, sealed).ok()
    };
    let held = store.held_chunks(&blob.blob_id)?;
    let mut done = u32::try_from(held.len()).unwrap_or(u32::MAX);
    progress(done);
    for idx in 0..blob.chunk_count {
        let last = idx + 1 == blob.chunk_count;
        // A stored chunk that no longer opens is damage on this disk, and is
        // fetched again like one that was never here.
        let here = store
            .get_chunk(&blob.blob_id, idx)?
            .and_then(|sealed| open(idx, &sealed));
        let fetched = if let Some(plain) = here {
            content.update(&plain);
            None
        } else {
            let sealed = match fetch_chunk(transport, blob, idx, grant, &mut patience).await? {
                BlobChunk::Bytes(sealed) => sealed,
                BlobChunk::Absent => return Ok(Downloaded::Absent),
                BlobChunk::PastEnd => return Ok(Downloaded::Rejected),
            };
            let Some(plain) = open(idx, &sealed) else {
                return Ok(Downloaded::Rejected);
            };
            content.update(&plain);
            Some(sealed)
        };
        if last && content.verify(&blob.content_hash).is_err() {
            // Every chunk opened, so the file was sealed under this key by
            // someone who wrote another hash beside it. No chunk is at fault
            // more than another.
            store.delete_all(&blob.blob_id)?;
            return Ok(Downloaded::Rejected);
        }
        if let Some(sealed) = fetched {
            store.put_chunk(&blob.blob_id, idx, &sealed)?;
            if !held.contains(&idx) {
                done += 1;
                progress(done);
            }
        }
    }
    Ok(if blob.chunk_count == 0 {
        Downloaded::Rejected
    } else {
        Downloaded::Complete
    })
}

/// One chunk, waiting out the relay's rate limit while `patience` lasts.
async fn fetch_chunk<T: Transport + ?Sized>(
    transport: &mut T,
    blob: &BlobRef,
    idx: u32,
    grant: Option<&[u8; 16]>,
    patience: &mut Duration,
) -> Result<BlobChunk, TransportError> {
    loop {
        match transport.blob_fetch_chunk(&blob.relay_id, idx, grant).await {
            Err(e) => wait_out_limit(e, patience).await?,
            answered => return answered,
        }
    }
}

/// Sleep for as long as the relay asked in refusing a chunk for its rate
/// limit, or hand the error back: when it is any other, when it named no wait,
/// and when the wait is more than `patience` has left.
///
/// Only a wait the relay named is taken, since guessing one is what the retry
/// schedule between attempts is for.
pub(crate) async fn wait_out_limit(
    refused: TransportError,
    patience: &mut Duration,
) -> Result<(), TransportError> {
    let wait = match &refused {
        TransportError::Server {
            code,
            retry_after: Some(wait),
            ..
        } if *code == ErrorCode::RateLimited.as_str() => (*wait).max(Duration::from_secs(1)),
        _ => return Err(refused),
    };
    if wait > *patience {
        return Err(refused);
    }
    *patience -= wait;
    tokio::time::sleep(wait).await;
    Ok(())
}

/// Read a whole committed blob whose chunk count nobody recorded: a snapshot
/// record or a key bundle, which this account sealed itself and opens whole.
/// `None` when the relay does not hold it.
///
/// # Errors
/// The transport's, and [`TransportError::Protocol`] for a blob that ends
/// before its first chunk or runs past [`MAX_RECORD_BYTES`].
pub(crate) async fn read_record<T: Transport + ?Sized>(
    transport: &mut T,
    blob_id: &[u8; 16],
    grant: Option<&[u8; 16]>,
) -> Result<Option<Vec<u8>>, TransportError> {
    let mut patience = RATE_LIMIT_WAIT_TOTAL;
    read_record_within(transport, blob_id, grant, &mut patience).await
}

/// [`read_record`], waiting out the relay's rate limit while `patience` lasts.
///
/// # Errors
/// As [`read_record`].
pub(crate) async fn read_record_within<T: Transport + ?Sized>(
    transport: &mut T,
    blob_id: &[u8; 16],
    grant: Option<&[u8; 16]>,
    patience: &mut Duration,
) -> Result<Option<Vec<u8>>, TransportError> {
    let mut body = Vec::new();
    for idx in 0u32.. {
        let chunk = loop {
            match transport.blob_fetch_chunk(blob_id, idx, grant).await {
                Err(e) => wait_out_limit(e, patience).await?,
                Ok(chunk) => break chunk,
            }
        };
        match chunk {
            BlobChunk::Bytes(bytes) if body.len() + bytes.len() <= MAX_RECORD_BYTES => {
                body.extend_from_slice(&bytes);
            }
            BlobChunk::Bytes(_) => {
                return Err(TransportError::Protocol(
                    "a record larger than any blob the relay commits".into(),
                ))
            }
            BlobChunk::PastEnd if idx > 0 => break,
            BlobChunk::PastEnd => {
                return Err(TransportError::Protocol("a blob with no chunks".into()))
            }
            // Collected while it was being read, or never there.
            BlobChunk::Absent => return Ok(None),
        }
    }
    Ok(Some(body))
}

#[cfg(test)]
mod tests;
