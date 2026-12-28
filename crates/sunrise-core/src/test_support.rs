//! Test-only fixtures shared by the blob modules' unit tests.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use parking_lot::Mutex;

use sunrise_crypto::keys::VaultRootKey;
use sunrise_domain::TaskDraft;
use sunrise_error::ErrorCode;
use sunrise_id::EntityRef;
use sunrise_sync::{
    BlobChunk, BlobCommit, BlobRemoval, BlobRestored, RemovedBlob, RemovingOp, Transport,
    TransportError,
};

use crate::blob_cache::BlobRef;
use crate::blob_transfer::{download, Downloaded};
use crate::commands::Command;
use crate::config::{Clock, CoreConfig, SystemRng};
use crate::core::Core;
use crate::unlock::Unlock;

/// A vault at `dir` on the production clock and RNG, under a fixed root key.
pub(crate) async fn open_vault(dir: &std::path::Path) -> Arc<Core> {
    let cfg = CoreConfig::production(dir.to_path_buf(), "0.1.0+test");
    Arc::new(
        Core::open(
            cfg,
            Unlock::DevicePaired {
                root: VaultRootKey::from_bytes([7u8; 32]),
                paired: None,
            },
        )
        .await
        .expect("open"),
    )
}

/// A freshly created task, for a test that needs something to attach to.
pub(crate) async fn a_task(core: &Core) -> EntityRef {
    core.submit(Command::CreateTask(TaskDraft {
        title: "Renew the passport".into(),
        ..Default::default()
    }))
    .await
    .expect("create task")
    .entity
}

/// When a [`SteppedClock`] starts.
pub(crate) const STEPPED_T0: u64 = 1_700_000_000_000;

/// A clock a test moves by hand.
#[derive(Debug)]
pub(crate) struct SteppedClock(Mutex<u64>);

impl SteppedClock {
    pub(crate) const fn at(ms: u64) -> Self {
        Self(Mutex::new(ms))
    }
    pub(crate) fn set(&self, ms: u64) {
        *self.0.lock() = ms;
    }
    pub(crate) fn advance(&self, ms: u64) {
        *self.0.lock() += ms;
    }
}

impl Clock for SteppedClock {
    fn now_ms(&self) -> u64 {
        *self.0.lock()
    }
}

/// [`open_vault`] on a clock the test holds.
pub(crate) async fn open_stepped(dir: &std::path::Path) -> (Arc<Core>, Arc<SteppedClock>) {
    let clock = Arc::new(SteppedClock(Mutex::new(STEPPED_T0)));
    let core = reopen_stepped(dir, &clock).await;
    (core, clock)
}

/// The vault at `dir` again, on the clock it had.
pub(crate) async fn reopen_stepped(dir: &std::path::Path, clock: &Arc<SteppedClock>) -> Arc<Core> {
    let cfg = CoreConfig::with_clock(
        dir.to_path_buf(),
        "0.1.0+test",
        clock.clone(),
        Arc::new(SystemRng),
    );
    Arc::new(
        Core::open(
            cfg,
            Unlock::DevicePaired {
                root: VaultRootKey::from_bytes([7u8; 32]),
                paired: None,
            },
        )
        .await
        .expect("open"),
    )
}

/// Attaching `att`'s file once more, as redoing its attach does: another
/// attachment of the same blob.
pub(crate) fn redo_attach(att: &sunrise_domain::Attachment) -> Command {
    Command::AttachFile(sunrise_domain::AttachmentDraft {
        parent: att.parent,
        filename: att.filename.clone(),
        mime_type: att.mime_type.clone(),
        size_bytes: att.size_bytes,
        blob_key: att.blob_key,
        blob_id: att.blob_id,
        chunk_count: att.chunk_count,
        content_hash: att.content_hash,
        ciphertext_hash: att.ciphertext_hash,
        width: att.width,
        height: att.height,
        thumbnail: att.thumbnail(),
    })
}

/// Takes back migration 0066, for a test that ages a vault to before it.
pub(crate) const UNDO_0066: &str = "DROP TABLE blob_staging;
     DROP TABLE blob_removals;
     DROP TABLE blob_returns;
     DROP TABLE blob_checks;
     ALTER TABLE blob_cache DROP COLUMN complete;
     ALTER TABLE blob_uploads DROP COLUMN last_error;
     DROP INDEX attachments_by_blob;
     DROP INDEX attachments_by_thumbnail_blob;";

/// `chunks` chunks of a file that repeats at no chunk boundary.
pub(crate) fn a_file_of(chunks: usize) -> Vec<u8> {
    (0..sunrise_crypto::blob_chunk::CHUNK_PLAINTEXT_LEN * chunks - 7)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect()
}

/// Take every chunk away and have the cache index notice, which is the state
/// of a replica that received the metadata op and not the ciphertext.
pub(crate) fn lose_chunks(core: &Core) {
    let store = core.blob_store().expect("the blob store");
    for blob in store.held_blobs().expect("list the blobs") {
        store.delete_all(&blob).expect("drop the chunks");
    }
    core.unindex_missing_blobs().expect("notice");
}

/// The sealed chunks of `blob` in `core`'s own store.
pub(crate) fn sealed_chunks(core: &Core, blob: &BlobRef) -> Vec<Vec<u8>> {
    let store = core.blob_store().expect("store");
    (0..blob.chunk_count)
        .map(|idx| {
            store
                .get_chunk(&blob.blob_id, idx)
                .expect("read")
                .expect("the chunk is here")
        })
        .collect()
}

/// Bring `blob` from `relay` into `core`, as a download does.
pub(crate) async fn arrive(core: &Core, blob: &BlobRef, relay: &mut BlobRelay) -> Downloaded {
    let store = core.blob_store().expect("store");
    let got = download(relay, &store, blob, None, |_| {})
        .await
        .expect("no transport error");
    if got == Downloaded::Complete {
        core.note_blob_cached(blob).expect("index");
    }
    got
}

/// What a [`BlobRelay`] answers a request for one chunk with, instead of
/// doing it.
type Refusal = Box<dyn FnMut(u32) -> Option<TransportError> + Send + Sync>;

/// The relay's blob API, in memory.
#[derive(Default)]
pub(crate) struct BlobRelay {
    /// Committed blobs, by the relay's name for them.
    pub blobs: HashMap<[u8; 16], Vec<Vec<u8>>>,
    /// Open uploads: their chunk count, and what has arrived.
    pub uploads: HashMap<String, (u32, BTreeMap<u32, Vec<u8>>)>,
    /// The relay's clock. A relay without one stands still.
    pub clock: Option<Arc<SteppedClock>>,
    /// Blobs said to be removed: by which op, since when, and whether that was
    /// confirmed.
    pub removals: HashMap<[u8; 16], (RemovingOp, u64, bool)>,
    /// Blobs that were removed for long enough, and are gone.
    pub collected: HashSet<[u8; 16]>,
    /// Every delete asked for.
    pub deletes: Vec<([u8; 16], RemovedBlob)>,
    /// Every restore asked for.
    pub restores: Vec<[u8; 16]>,
    /// Every word of having told of all restores, and every ask for the time.
    pub told: Vec<Option<u64>>,
    /// Loses every restore on the way here.
    pub drop_restores: bool,
    /// Knows nothing of being told of restores.
    pub too_old: bool,
    /// Uploads reserved so far.
    pub inits: u32,
    /// The chunk of every `PUT`, refused or not.
    pub puts: Vec<u32>,
    /// The chunk of every `GET`, refused or not.
    pub gets: Vec<u32>,
    /// Refuses a `PUT`.
    pub refuse_put: Option<Refusal>,
    /// Refuses a `GET`.
    pub refuse_get: Option<Refusal>,
    /// Commit the next upload and lose the answer.
    pub lose_commit: bool,
    /// Every question which blobs are missing.
    pub asked: Vec<Vec<[u8; 16]>>,
    /// Does not answer that question.
    pub refuse_missing: Option<fn() -> TransportError>,
}

impl BlobRelay {
    /// A relay that holds `blob`, as sealed in `core`.
    pub(crate) fn holding(core: &Core, blob: &BlobRef) -> Self {
        let mut relay = Self::default();
        relay.blobs.insert(blob.relay_id, sealed_chunks(core, blob));
        relay
    }
}

/// The link going away in the middle of a request.
pub(crate) fn dropped() -> TransportError {
    TransportError::Unavailable("connection reset".into())
}

#[async_trait]
impl Transport for BlobRelay {
    async fn send_frame(&mut self, _frame: Vec<u8>) -> Result<(), TransportError> {
        Ok(())
    }
    async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        Ok(None)
    }
    async fn close(&mut self) -> Result<(), TransportError> {
        Ok(())
    }
    async fn blob_init(
        &mut self,
        _stream_id: &[u8; 16],
        chunk_count: u32,
        _size_bytes: u64,
    ) -> Result<String, TransportError> {
        self.inits += 1;
        let id = format!("up_{}", self.inits);
        self.uploads
            .insert(id.clone(), (chunk_count, BTreeMap::new()));
        Ok(id)
    }
    async fn blob_upload_status(
        &mut self,
        upload_id: &str,
    ) -> Result<Option<Vec<u32>>, TransportError> {
        Ok(self
            .uploads
            .get(upload_id)
            .map(|(_, held)| held.keys().copied().collect()))
    }
    async fn blob_put_chunk(
        &mut self,
        upload_id: &str,
        chunk_idx: u32,
        bytes: &[u8],
    ) -> Result<(), TransportError> {
        self.puts.push(chunk_idx);
        if let Some(e) = self.refuse_put.as_mut().and_then(|f| f(chunk_idx)) {
            return Err(e);
        }
        let (_, held) = self.uploads.get_mut(upload_id).expect("an open upload");
        held.insert(chunk_idx, bytes.to_vec());
        Ok(())
    }
    async fn blob_finalize(
        &mut self,
        upload_id: &str,
        ciphertext_hash: &[u8; 32],
        chunk_hashes: &[[u8; 32]],
    ) -> Result<BlobCommit, TransportError> {
        let (count, held) = self.uploads.get(upload_id).expect("an open upload");
        assert_eq!(held.len(), *count as usize, "every chunk is here");
        for (chunk, hash) in held.values().zip(chunk_hashes) {
            if sunrise_crypto::ciphertext_hash(std::iter::once(chunk.as_slice())) != *hash {
                return Err(TransportError::Server {
                    // As `SseTransport` reads `BLOB_HASH_MISMATCH`.
                    code: ErrorCode::SyncOpInvalid.as_str(),
                    message: "chunk hash mismatch".into(),
                    retry_after: None,
                });
            }
        }
        let (count, held) = self.uploads.remove(upload_id).expect("an open upload");
        let chunks: Vec<Vec<u8>> = held.into_values().collect();
        let mut blob_id = [0u8; 16];
        blob_id.copy_from_slice(&ciphertext_hash[..16]);
        let size_bytes = chunks.iter().map(|c| c.len() as u64).sum();
        self.blobs.insert(blob_id, chunks);
        self.removals.remove(&blob_id);
        self.collected.remove(&blob_id);
        if std::mem::take(&mut self.lose_commit) {
            return Err(dropped());
        }
        Ok(BlobCommit {
            blob_id,
            size_bytes,
            chunk_count: count,
        })
    }
    async fn blob_fetch_chunk(
        &mut self,
        blob_id: &[u8; 16],
        chunk_idx: u32,
        _grant: Option<&[u8; 16]>,
    ) -> Result<BlobChunk, TransportError> {
        self.gets.push(chunk_idx);
        if let Some(e) = self.refuse_get.as_mut().and_then(|f| f(chunk_idx)) {
            return Err(e);
        }
        Ok(match self.blobs.get(blob_id) {
            None => BlobChunk::Absent,
            Some(chunks) => chunks
                .get(chunk_idx as usize)
                .map_or(BlobChunk::PastEnd, |c| BlobChunk::Bytes(c.clone())),
        })
    }
    async fn blob_delete(
        &mut self,
        blob_id: &[u8; 16],
        removed: &RemovedBlob,
    ) -> Result<BlobRemoval, TransportError> {
        self.deletes.push((*blob_id, *removed));
        let now_ms = self.now_ms();
        let since = now_ms.saturating_sub(removed.removed_for_ms);
        let mark = self
            .removals
            .entry(*blob_id)
            .and_modify(|m| {
                *m = if m.0 == removed.removed_by {
                    (m.0, m.1.min(since), m.2)
                } else {
                    (removed.removed_by, since, false)
                }
            })
            .or_insert((removed.removed_by, since, false));
        let period_ends_in_ms = (mark.1 + RELAY_PERIOD_MS).saturating_sub(now_ms);
        mark.2 |= period_ends_in_ms == 0 && removed.period_over;
        Ok(BlobRemoval {
            period_ends_in_ms,
            held: self.blobs.contains_key(blob_id),
            collected: mark.2 && self.collected.contains(blob_id),
        })
    }
    async fn blob_restore(&mut self, blob_id: &[u8; 16]) -> Result<BlobRestored, TransportError> {
        if self.drop_restores {
            return Err(dropped());
        }
        self.restores.push(*blob_id);
        self.removals.remove(blob_id);
        Ok(BlobRestored {
            held: self.blobs.contains_key(blob_id),
            erased: self.collected.contains(blob_id),
        })
    }
    async fn blob_restores_told(&mut self, as_of_ms: Option<u64>) -> Result<u64, TransportError> {
        if self.too_old {
            return Err(TransportError::Server {
                code: ErrorCode::SyncOpInvalid.as_str(),
                message: "no such route".into(),
                retry_after: None,
            });
        }
        self.told.push(as_of_ms);
        Ok(self.now_ms())
    }
    async fn blobs_missing(&mut self, blobs: &[[u8; 16]]) -> Result<Vec<[u8; 16]>, TransportError> {
        if let Some(refusal) = self.refuse_missing {
            return Err(refusal());
        }
        self.asked.push(blobs.to_vec());
        let missing = blobs.iter().filter(|id| !self.blobs.contains_key(*id));
        Ok(missing.copied().collect())
    }
}

/// How long [`BlobRelay`] keeps a removed blob.
const RELAY_PERIOD_MS: u64 = 30 * 24 * 60 * 60 * 1_000;

impl BlobRelay {
    fn now_ms(&self) -> u64 {
        self.clock.as_ref().map_or(0, |c| c.now_ms())
    }

    /// The relay's maintenance: every confirmed removal's bytes go.
    pub(crate) fn collect(&mut self) {
        for (blob_id, _) in self.removals.iter().filter(|(_, m)| m.2) {
            self.blobs.remove(blob_id);
            self.collected.insert(*blob_id);
        }
    }
}

/// The relay's `429`, naming how long to wait.
pub(crate) fn rate_limited(wait_secs: u64) -> TransportError {
    TransportError::Server {
        code: ErrorCode::RateLimited.as_str(),
        message: "slow down".into(),
        retry_after: Some(std::time::Duration::from_secs(wait_secs)),
    }
}
