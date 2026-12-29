//! The attachment byte path: seal, store, reassemble, verify.
//!
//! `Command::AttachFile` records *metadata about bytes that already exist*.
//! Until this module, nothing in the workspace put those bytes anywhere: the
//! metadata command was reachable, the relay's chunk routes were mounted, and
//! the two had no client between them. An attachment could be described and
//! never read back.
//!
//! # Why this is on `Core` and not on a client
//!
//! Every step is a decision the core already owns. The per-blob key comes from
//! the injected [`crate::config::Rng`], so a test gets a deterministic one and
//! the `clippy.toml` determinism gate stays satisfied. The chunking, sealing
//! and content hash are the frozen v1 format in
//! `docs/03-crypto/data-encryption-format.md` §Blob chunks. A client that did
//! any of it would be a second implementation of a wire format, and a wrong one
//! would produce attachments only that client could open.
//!
//! # One chunk at a time, and all or nothing
//!
//! A file is read, sealed and stored a chunk at a time, and read back the same
//! way, so neither holds more than a chunk of it in memory.
//!
//! The chunks are files and the attachment is rows, and nothing makes the two
//! one transaction. So a `blob_staging` row is written before the first chunk,
//! and `commit_staged` takes it away in the transaction that writes the
//! attachment, its upload and its place in the cache. Whatever stops an attach
//! before that leaves the staging row, and what it names is deleted: by
//! `Staged` when the attach itself ends early, and at the next launch when
//! the process did.
//!
//! # What this does not do
//!
//! Chunks land in **this vault's** blob store, and this module stops there.
//! Getting them to the relay so a paired device can fetch them —
//! `POST /blobs/init` → `PUT` → `finalize` — is `crate::blob_upload`, driven by
//! [`crate::sync_driver`]. That split is the point: attaching a file is a local
//! call the user is waiting on, and it has to finish on a device with no
//! network.
//!
//! So an attachment is readable on the device that made it from the moment
//! it is attached, and readable elsewhere once the upload and the fetch
//! have both run. In between, and for an attachment whose bytes this device has
//! chosen not to fetch, [`Core::attachment_bytes`] reports
//! [`AttachError::BytesNotHere`] rather than pretending, so a client can say so.
//!
//! "Chosen not to fetch" is a decision with a way out of it, which is the part
//! issue #227 reported missing. [`Core::fetch_attachment`], in this crate's
//! private `blob_fetch` module, asks for one named attachment whatever its
//! size, and is what a client's "Download" button calls.

use std::io::{Read, Write};

use crate::blob_cache::{upsert_cached, BlobRef};
use crate::blob_upload::queue_upload;
use crate::bytes::{hex_short, to16};
use crate::commands::Command;
use crate::core::{Core, CoreError};
use crate::queries::{Query, QueryResult};
use rusqlite::{params, Connection};
use sunrise_crypto::blob_chunk::{
    chunk_count_for, content_hash, open_chunk, seal_chunk, verify_content, BlobChunkError,
    CiphertextHasher, ContentHasher, CHUNK_PLAINTEXT_LEN,
};
use sunrise_domain::validation::MAX_ATTACHMENT_BYTES;
use sunrise_domain::{Attachment, AttachmentDraft, Thumbnail, MAX_THUMBNAIL_BYTES};
use sunrise_id::EntityRef;
use sunrise_storage::{BlobStore, BlobStoreError};
use thiserror::Error;

/// Errors from the attachment byte path.
#[derive(Debug, Error)]
pub enum AttachError {
    /// An attachment must have bytes; a zero-length file is refused rather
    /// than recorded as an attachment with nothing to fetch.
    #[error("an attachment cannot be empty")]
    Empty,
    /// Over `docs/02-domain/attachments.md`'s per-attachment ceiling.
    #[error("attachment is {size} bytes, over the {MAX_ATTACHMENT_BYTES}-byte limit")]
    TooLarge {
        /// The offending size.
        size: u64,
    },
    /// The file ended before, or went on past, the size it was attached as:
    /// something was writing to it. Nothing was recorded.
    #[error("the file changed while it was being attached")]
    Changed,
    /// The file could not be read, or the copy could not be written.
    #[error("the file could not be read or written: {0}")]
    File(#[source] std::io::Error),
    /// The id did not name a live attachment in this vault.
    #[error("no such attachment: {0}")]
    NotFound(EntityRef),
    /// The metadata is here and the chunks are not — the usual case for an
    /// attachment created on another device, whose bytes were never fetched.
    #[error("attachment {id} has no bytes on this device")]
    BytesNotHere {
        /// The attachment.
        id: EntityRef,
    },
    /// The bytes cannot be fetched because no device ever uploaded them: the
    /// attachment predates [`sunrise_domain::Attachment::ciphertext_hash`], so
    /// this replica cannot even *name* the blob on the relay.
    ///
    /// Terminal. Distinct from [`AttachError::BytesNotHere`] on purpose: that
    /// one is an invitation to press Download, and this one is the answer that
    /// pressing it will never work.
    #[error("attachment {id} was never uploaded, so there is nothing to fetch")]
    NotOnRelay {
        /// The attachment.
        id: EntityRef,
    },
    /// The attachment was deleted, its bytes were erased once the time to take
    /// that back was over, and it was restored after that. No device this one
    /// could ask has them.
    #[error("attachment {id} was erased before it was restored")]
    Erased {
        /// The attachment.
        id: EntityRef,
    },
    /// [`Core::fetch_attachment`] was called on a vault with no sync driver
    /// running, so nothing could ever service the request.
    ///
    /// Not a hang and not a silent failure: an offline vault is a legitimate
    /// state — the CLI opens one for every subcommand but `sync` — and a
    /// Download button there has to say so rather than spin.
    #[error("attachment {id} cannot be fetched: this vault has no sync session")]
    SyncOffline {
        /// The attachment.
        id: EntityRef,
    },
    /// A client called [`Core::cancel_attachment_fetch`] while the transfer was
    /// running. The request is marked `partial`; asking again goes on from the
    /// chunks that arrived.
    #[error("the download of attachment {id} was cancelled")]
    FetchCancelled {
        /// The attachment.
        id: EntityRef,
    },
    /// The relay could not serve the blob within the attempt ceiling. The
    /// request is marked `partial`; asking again goes on from the chunks that
    /// arrived.
    #[error("attachment {id} could not be fetched from the relay")]
    FetchUnavailable {
        /// The attachment.
        id: EntityRef,
    },
    /// The relay has not got the bytes: the device that attached the file has not
    /// finished uploading it, or the relay lost it. The request is marked
    /// `partial`. Asking again helps once a device that has the file has been
    /// connected (`crate::blob_reupload`).
    #[error(
        "the relay does not have the file of attachment {id}; it comes back when a device \
         that has the file syncs"
    )]
    AbsentOnRelay {
        /// The attachment.
        id: EntityRef,
    },
    /// The thumbnail a client supplied is not one ADR-0053 §1 allows: not a
    /// JPEG or PNG, bytes that are not the format named, or over one chunk.
    /// Refused before anything is written; the client attaches again without
    /// it.
    #[error("the thumbnail is not a JPEG or PNG of at most one chunk: {0}")]
    BadThumbnail(&'static str),
    /// Chunk crypto failed: a wrong key, a chunk from another blob, or an
    /// altered one.
    #[error(transparent)]
    Chunk(#[from] BlobChunkError),
    /// The blob store could not be read or written.
    #[error(transparent)]
    Store(#[from] BlobStoreError),
    /// The command or query around the bytes failed.
    #[error(transparent)]
    Core(#[from] Box<CoreError>),
}

impl From<CoreError> for AttachError {
    fn from(e: CoreError) -> Self {
        Self::Core(Box::new(e))
    }
}

/// A thumbnail image a client rendered from the original (ADR-0053 §1).
///
/// The client renders it, because only the platform can decode the original;
/// the core seals it, because the blob format is the core's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThumbnailImage {
    /// `image/jpeg` or `image/png`.
    pub mime_type: String,
    /// The encoded image, at most one chunk.
    pub bytes: Vec<u8>,
}

impl ThumbnailImage {
    /// Refuse a thumbnail of a type a receiver may not be able to decode, of
    /// bytes that are not the type they claim, or over one chunk.
    fn check(&self) -> Result<(), AttachError> {
        const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF];
        const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let magic = match self.mime_type.as_str() {
            "image/jpeg" => JPEG,
            "image/png" => PNG,
            _ => return Err(AttachError::BadThumbnail("not image/jpeg or image/png")),
        };
        if self.bytes.is_empty() || self.bytes.len() > MAX_THUMBNAIL_BYTES as usize {
            return Err(AttachError::BadThumbnail("empty or over one chunk"));
        }
        if !self.bytes.starts_with(magic) {
            return Err(AttachError::BadThumbnail("bytes do not match the type"));
        }
        Ok(())
    }
}

/// What a client may record about an attachment beyond its bytes: the
/// original's dimensions and a thumbnail (ADR-0053 §1–§2).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttachPreview {
    /// The original's width in pixels, when known.
    pub width: Option<u32>,
    /// The original's height in pixels, when known.
    pub height: Option<u32>,
    /// The thumbnail, when the platform could render one.
    pub thumbnail: Option<ThumbnailImage>,
}

/// A file to attach, as far as a client knows it before reading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAttachment {
    /// The task it goes on.
    pub parent: EntityRef,
    /// Its name.
    pub filename: String,
    /// Its MIME type, which is the client's to say.
    pub mime_type: String,
    /// Its size in bytes. Every chunk is sealed as "n of m", so the count has
    /// to be known before the first one is.
    pub size_bytes: u64,
    /// What the platform could tell about the file.
    pub preview: AttachPreview,
}

/// The blobs an attach has begun to write, deleted with their chunks when it
/// ends before they are an attachment's.
struct Staged<'a> {
    core: &'a Core,
    store: BlobStore,
    blobs: Vec<[u8; 16]>,
}

impl Staged<'_> {
    /// Record `blob_id` as being written. Before its first chunk is.
    fn begin(&mut self, blob_id: [u8; 16]) -> Result<(), CoreError> {
        let now_ms = i64::try_from(self.core.now_ms()).unwrap_or(i64::MAX);
        self.core.db().conn().execute(
            "INSERT OR REPLACE INTO blob_staging (blob_id, created_at_ms) VALUES (?, ?)",
            params![&blob_id[..], now_ms],
        )?;
        self.blobs.push(blob_id);
        Ok(())
    }
}

impl Drop for Staged<'_> {
    /// The blobs an attachment took are no longer staged, and stay.
    fn drop(&mut self) {
        for blob_id in &self.blobs {
            discard_staged(self.core, &self.store, blob_id);
        }
    }
}

/// Delete `blob_id`'s chunks and its staging row, if it is still staged. A
/// failure leaves the row, and the next launch tries again.
fn discard_staged(core: &Core, store: &BlobStore, blob_id: &[u8; 16]) {
    let db = core.db();
    let discard = || -> Result<(), CoreError> {
        let staged: bool = db.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM blob_staging WHERE blob_id = ?)",
            params![&blob_id[..]],
            |r| r.get(0),
        )?;
        if staged {
            store.delete_all(blob_id)?;
            db.conn().execute(
                "DELETE FROM blob_staging WHERE blob_id = ?",
                params![&blob_id[..]],
            )?;
        }
        Ok(())
    };
    if let Err(e) = discard() {
        tracing::warn!(
            ev = "core.attachment.staged_not_discarded",
            blob_h = hex_short(blob_id),
            cause = %e,
            "the chunks of a file that was not attached could not be deleted yet"
        );
    }
}

/// In the transaction that writes `att`: queue the blobs [`Core::attach_from`]
/// staged for it, and index them in the cache. A blob that was not staged is
/// one a client sealed and uploads itself, or a redo of an attach, whose bytes
/// were queued the first time.
pub(crate) fn commit_staged(
    conn: &Connection,
    att: &Attachment,
    now_ms: i64,
) -> rusqlite::Result<()> {
    let original = (BlobRef::original(att), att.ciphertext_hash);
    let thumbnail = BlobRef::thumbnail(att).zip(att.thumbnail_ciphertext_hash);
    for (blob, hash) in std::iter::once(original).chain(thumbnail) {
        let staged = conn.execute(
            "DELETE FROM blob_staging WHERE blob_id = ?",
            params![&blob.blob_id[..]],
        )?;
        if staged > 0 {
            queue_upload(conn, att.parent, &blob, &hash, now_ms)?;
            upsert_cached(conn, &blob, now_ms, true)?;
        }
    }
    Ok(())
}

/// Fill `buf` from `file`, short only at its end.
fn read_chunk(file: &mut (dyn Read + Send), buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match file.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

impl Core {
    /// Seal `bytes`, store them in this vault's blob store, and record the
    /// attachment against `parent`, with no thumbnail or dimensions.
    ///
    /// # Errors
    ///
    /// As [`Core::attach_file_with`].
    pub async fn attach_file(
        &self,
        parent: EntityRef,
        filename: String,
        mime_type: String,
        bytes: &[u8],
    ) -> Result<Attachment, AttachError> {
        self.attach_file_with(parent, filename, mime_type, bytes, AttachPreview::default())
            .await
    }

    /// [`Core::attach_from`] for a file already in memory.
    ///
    /// # Errors
    ///
    /// As [`Core::attach_from`].
    pub async fn attach_file_with(
        &self,
        parent: EntityRef,
        filename: String,
        mime_type: String,
        bytes: &[u8],
        preview: AttachPreview,
    ) -> Result<Attachment, AttachError> {
        let file = NewAttachment {
            parent,
            filename,
            mime_type,
            size_bytes: bytes.len() as u64,
            preview,
        };
        self.attach_from(file, &mut &bytes[..]).await
    }

    /// Seal what `reader` holds, store it in this vault's blob store, and
    /// record it as an attachment: the one way a file gets in, whole or not at
    /// all. One call per file; two may run at once.
    ///
    /// The key is minted here and travels only inside the attachment op, which
    /// is itself sealed under the parent Stream's key — so the bytes are end-
    /// to-end protected and the relay cannot open them.
    ///
    /// The reader is read a chunk at a time, on the thread that polls this, so
    /// a client calls it off its main one. Dropping the future leaves nothing
    /// behind.
    ///
    /// A thumbnail is sealed as a second blob under its own fresh key and id
    /// (ADR-0053 §2) and queued for upload beside the original. When the
    /// vault cannot take the `attachment.thumbnail` feature yet, because a
    /// paired device does not support it, the attachment is recorded without
    /// the thumbnail and the dimensions.
    ///
    /// # Errors
    ///
    /// [`CoreError::Closed`] after close, [`AttachError::Empty`],
    /// [`AttachError::TooLarge`] or [`AttachError::BadThumbnail`] before
    /// anything is read; [`AttachError::Changed`] when the reader does not hold
    /// the size named, [`AttachError::File`] when it fails, or a store or
    /// command error after. None of them leaves an attachment or a chunk.
    pub async fn attach_from(
        &self,
        file: NewAttachment,
        reader: &mut (dyn Read + Send),
    ) -> Result<Attachment, AttachError> {
        self.ensure_open()?;
        self.ensure_writable()?;
        let NewAttachment {
            parent,
            filename,
            mime_type,
            size_bytes,
            preview,
        } = file;
        if size_bytes == 0 {
            return Err(AttachError::Empty);
        }
        if size_bytes > MAX_ATTACHMENT_BYTES {
            return Err(AttachError::TooLarge { size: size_bytes });
        }
        if let Some(t) = &preview.thumbnail {
            t.check()?;
        }

        let mut blob_key = [0u8; 32];
        self.rng().fill_bytes(&mut blob_key);
        let mut blob_id = [0u8; 16];
        self.rng().fill_bytes(&mut blob_id);

        let mut staged = Staged {
            core: self,
            store: self.blob_store()?,
            blobs: Vec::new(),
        };
        staged.begin(blob_id)?;
        let chunk_count = chunk_count_for(size_bytes);
        // The ciphertext hash accumulates here and nowhere else. It is the only
        // name the relay knows this blob by, and this loop is the one moment
        // every sealed chunk exists.
        let mut ciphertext = CiphertextHasher::new();
        let mut content = ContentHasher::new();
        let mut buf = vec![0u8; CHUNK_PLAINTEXT_LEN];
        let mut left = size_bytes;
        for idx in 0..chunk_count {
            let want = usize::try_from(left).map_or(buf.len(), |n| n.min(buf.len()));
            if read_chunk(reader, &mut buf[..want]).map_err(AttachError::File)? != want {
                return Err(AttachError::Changed);
            }
            left -= want as u64;
            let piece = &buf[..want];
            content.update(piece);
            let sealed = seal_chunk(&blob_key, &blob_id, idx, chunk_count, piece)?;
            ciphertext.update(&sealed);
            staged.store.put_chunk(&blob_id, idx, &sealed)?;
            // A sync session on this thread gets its turn between chunks.
            tokio::task::yield_now().await;
        }
        if read_chunk(reader, &mut buf[..1]).map_err(AttachError::File)? != 0 {
            return Err(AttachError::Changed);
        }
        let thumbnail = match &preview.thumbnail {
            Some(image) => Some(self.seal_thumbnail(&mut staged, image, &blob_key, &blob_id)?),
            None => None,
        };

        let draft = AttachmentDraft {
            parent,
            filename,
            mime_type,
            size_bytes,
            blob_key,
            blob_id,
            chunk_count,
            content_hash: content.finish(),
            ciphertext_hash: ciphertext.finish(),
            width: preview.width,
            height: preview.height,
            thumbnail,
        };
        // Writes the attachment, its uploads and its cache rows together
        // (`commit_staged`), and wakes the driver.
        let result = self.submit(Command::AttachFile(draft)).await?;
        let att = self.attachment_row(result.entity).await?;
        // The attachment is there whatever becomes of the cache's limit.
        if let Err(e) = self.make_room_for(&BlobRef::original(&att)) {
            tracing::warn!(
                ev = "core.attachment.cache_enforce_failed",
                cause = %e,
                "the attachment cache could not be brought under its limit after an attach"
            );
        }
        Ok(att)
    }

    /// Seal `image` as a one-chunk blob under a fresh key and id, and store
    /// it. The key and id are drawn until neither equals the original's: a
    /// shared key is a nonce reuse, and a shared id would file both blobs'
    /// chunks in one directory.
    fn seal_thumbnail(
        &self,
        staged: &mut Staged<'_>,
        image: &ThumbnailImage,
        original_key: &[u8; 32],
        original_id: &[u8; 16],
    ) -> Result<Thumbnail, AttachError> {
        let mut blob_key = *original_key;
        while blob_key == *original_key {
            self.rng().fill_bytes(&mut blob_key);
        }
        let mut blob_id = *original_id;
        while blob_id == *original_id {
            self.rng().fill_bytes(&mut blob_id);
        }
        staged.begin(blob_id)?;
        let sealed = seal_chunk(&blob_key, &blob_id, 0, 1, &image.bytes)?;
        let mut hasher = CiphertextHasher::new();
        hasher.update(&sealed);
        staged.store.put_chunk(&blob_id, 0, &sealed)?;
        Ok(Thumbnail {
            blob_id,
            blob_key,
            mime_type: image.mime_type.clone(),
            size_bytes: u32::try_from(image.bytes.len()).unwrap_or(u32::MAX),
            content_hash: content_hash(&image.bytes),
            ciphertext_hash: hasher.finish(),
        })
    }

    /// One attachment's thumbnail: its MIME type and its plaintext, verified.
    ///
    /// `Ok(None)` for an attachment with no usable thumbnail, which a client
    /// draws as the file-type icon.
    ///
    /// # Errors
    ///
    /// [`AttachError::NotFound`] for an unknown or tombstoned id,
    /// [`AttachError::BytesNotHere`] when the thumbnail has not been fetched
    /// yet, and [`AttachError::Chunk`] when what is stored does not open.
    pub async fn thumbnail_bytes(
        &self,
        id: EntityRef,
    ) -> Result<Option<(String, Vec<u8>)>, AttachError> {
        self.ensure_open()?;
        let att = self.attachment_row(id).await?;
        let Some(thumb) = att.thumbnail() else {
            return Ok(None);
        };
        let store = self.blob_store()?;
        let sealed = store
            .get_chunk(&thumb.blob_id, 0)?
            .ok_or(AttachError::BytesNotHere { id })?;
        let plain = open_chunk(&thumb.blob_key, &thumb.blob_id, 0, 1, &sealed)?;
        verify_content(&plain, &thumb.content_hash)?;
        Ok(Some((thumb.mime_type, plain)))
    }

    /// Reassemble one attachment's plaintext in memory: [`Core::write_attachment_to`]
    /// for a caller that draws the bytes rather than handing them to a file.
    ///
    /// # Errors
    ///
    /// As [`Core::write_attachment_to`].
    pub async fn attachment_bytes(&self, id: EntityRef) -> Result<Vec<u8>, AttachError> {
        let mut out = Vec::new();
        self.write_attachment_to(id, &mut out).await?;
        Ok(out)
    }

    /// Write one attachment's plaintext to `out` a chunk at a time, and return
    /// how much that was.
    ///
    /// Each chunk's AEAD tag is checked before the chunk is written. The
    /// content hash the metadata claims covers the whole file, so it is checked
    /// after the last one (`docs/03-crypto/data-encryption-format.md`): on an
    /// error `out` may hold part of the file, or all of a wrong one, and a
    /// caller deletes it.
    ///
    /// # Errors
    ///
    /// [`AttachError::NotFound`] for an unknown or tombstoned id,
    /// [`AttachError::BytesNotHere`] when the metadata arrived but the chunks
    /// did not, [`AttachError::Chunk`] when what is stored does not open or
    /// does not hash to its claim, and [`AttachError::File`] when `out` fails.
    pub async fn write_attachment_to(
        &self,
        id: EntityRef,
        out: &mut (dyn Write + Send),
    ) -> Result<u64, AttachError> {
        self.ensure_open()?;
        let att = self.attachment_row(id).await?;
        let store = self.blob_store()?;
        if !store.has_all(&att.blob_id, att.chunk_count)? {
            return Err(AttachError::BytesNotHere { id });
        }
        // Every preview and every open reads through here, so this is where
        // the cache learns what was used last (ADR-0053 §5).
        self.touch_blob(&att.blob_id)?;
        let mut content = ContentHasher::new();
        let mut written = 0u64;
        for idx in 0..att.chunk_count {
            let sealed = store
                .get_chunk(&att.blob_id, idx)?
                .ok_or(AttachError::BytesNotHere { id })?;
            let plain = open_chunk(&att.blob_key, &att.blob_id, idx, att.chunk_count, &sealed)?;
            content.update(&plain);
            out.write_all(&plain).map_err(AttachError::File)?;
            written += plain.len() as u64;
            tokio::task::yield_now().await;
        }
        content.verify(&att.content_hash)?;
        out.flush().map_err(AttachError::File)?;
        Ok(written)
    }

    /// Set the local copy of every attachment in order, at launch: delete what
    /// an attach that never finished left, forget what the cache index says is
    /// here and is not, erase what was removed long enough ago in a vault with
    /// no other device to ask, and bring the cache under its limit.
    ///
    /// # Errors
    /// Storage or blob store failures.
    pub(crate) fn tidy_attachments(&self) -> Result<(), AttachError> {
        let store = self.blob_store()?;
        let staged = {
            let db = self.db();
            let mut stmt = db
                .conn()
                .prepare("SELECT blob_id FROM blob_staging")
                .map_err(CoreError::from)?;
            let rows = stmt
                .query_map([], |r| r.get::<_, Vec<u8>>(0))
                .and_then(Iterator::collect::<rusqlite::Result<Vec<_>>>)
                .map_err(CoreError::from)?;
            rows
        };
        for blob_id in staged.iter().filter_map(|raw| to16(raw)) {
            discard_staged(self, &store, &blob_id);
        }
        self.unindex_missing_blobs()?;
        self.erase_removed_blobs_alone()?;
        self.enforce_attachment_cache()?;
        Ok(())
    }

    /// Whether this device holds every chunk of `att`.
    ///
    /// A client needs this to decide between "open" and "not downloaded" on a
    /// row it has metadata for, without reassembling the file to find out.
    ///
    /// # Errors
    ///
    /// A blob-store read error.
    pub fn attachment_is_local(&self, att: &Attachment) -> Result<bool, AttachError> {
        self.ensure_open()?;
        let store = self.blob_store()?;
        Ok(store.has_all(&att.blob_id, att.chunk_count)?)
    }

    /// Whether `att`'s bytes were sealed on this device and have not reached
    /// the relay, so this device may hold the only copy.
    ///
    /// `false` once the relay has committed them, and on every device that
    /// did not attach the file. It says nothing about why they are still here:
    /// a vault with no relay answers `true` for everything it attached.
    /// [`crate::DomainEvent::Updated`] names the attachment when it changes.
    ///
    /// # Errors
    ///
    /// The vault being closed, or a storage read error.
    pub fn attachment_upload_pending(&self, att: &Attachment) -> Result<bool, AttachError> {
        self.ensure_open()?;
        Ok(self.blob_upload_queued(&att.blob_id)?)
    }

    /// One live attachment by id.
    pub(crate) async fn attachment_row(&self, id: EntityRef) -> Result<Attachment, AttachError> {
        match self.query(Query::EntityById(id)).await {
            Ok(QueryResult::Attachments(rows)) => rows
                .into_iter()
                .next()
                .ok_or(AttachError::NotFound(id))
                .and_then(|a| {
                    if a.deleted {
                        Err(AttachError::NotFound(id))
                    } else {
                        Ok(a)
                    }
                }),
            // A non-attachment id, and an engine `NotFound`, are the same
            // answer to the caller: this vault has no such attachment.
            Ok(_) | Err(CoreError::Engine(_)) => Err(AttachError::NotFound(id)),
            Err(e) => Err(AttachError::from(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CoreConfig;
    use crate::test_support::a_task;
    use crate::unlock::Unlock;
    use parking_lot::Mutex as PLMutex;
    use std::future::Future;
    use std::sync::Arc;
    use sunrise_crypto::keys::VaultRootKey;

    #[derive(Debug)]
    struct FakeClock(PLMutex<u64>);
    impl crate::config::Clock for FakeClock {
        fn now_ms(&self) -> u64 {
            *self.0.lock()
        }
    }

    /// A counting RNG. Not for production, and that is the point: an
    /// attachment's blob key and blob id come from the injected source, so a
    /// test can assert the exact bytes that were sealed.
    #[derive(Debug, Default)]
    struct CountingRng(PLMutex<u8>);
    impl crate::config::Rng for CountingRng {
        fn fill_bytes(&self, dest: &mut [u8]) {
            let mut n = self.0.lock();
            for b in dest.iter_mut() {
                *b = *n;
                *n = n.wrapping_add(1);
            }
        }
    }

    async fn open_vault(dir: &std::path::Path) -> Core {
        let cfg = CoreConfig::with_clock(
            dir.to_path_buf(),
            "0.1.0+test",
            Arc::new(FakeClock(PLMutex::new(1_700_000_000_000))),
            Arc::new(CountingRng::default()),
        );
        Core::open(
            cfg,
            Unlock::DevicePaired {
                root: VaultRootKey::from_bytes([7u8; 32]),
                paired: None,
            },
        )
        .await
        .expect("open")
    }

    #[tokio::test]
    async fn a_file_round_trips_through_the_vault() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let task = a_task(&core).await;

        let bytes = b"%PDF-1.7 a small document".to_vec();
        let att = core
            .attach_file(task, "form.pdf".into(), "application/pdf".into(), &bytes)
            .await
            .expect("attach");

        assert_eq!(att.parent, task);
        assert_eq!(att.filename, "form.pdf");
        assert_eq!(att.size_bytes, bytes.len() as u64);
        assert_eq!(att.chunk_count, 1);
        assert!(core.attachment_is_local(&att).expect("locality"));
        assert_eq!(core.attachment_bytes(att.id).await.expect("read"), bytes);
    }

    /// The reason `chunk_count` exists: a file past one chunk has to reassemble
    /// in order, and the boundary is where an off-by-one would hide.
    #[tokio::test]
    async fn a_multi_chunk_file_reassembles_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let task = a_task(&core).await;

        let bytes: Vec<u8> = (0..CHUNK_PLAINTEXT_LEN * 2 + 11)
            .map(|i| u8::try_from(i % 251).unwrap_or(0))
            .collect();
        let att = core
            .attach_file(task, "scan.png".into(), "image/png".into(), &bytes)
            .await
            .expect("attach");
        assert_eq!(att.chunk_count, 3);
        assert_eq!(core.attachment_bytes(att.id).await.expect("read"), bytes);
    }

    /// Attachment metadata syncs; blob chunks do not. A replica that has the
    /// row and not the bytes must say so rather than return a short file or an
    /// opaque store error.
    #[tokio::test]
    async fn metadata_without_chunks_reports_that_the_bytes_are_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let task = a_task(&core).await;
        let att = core
            .attach_file(task, "notes.txt".into(), "text/plain".into(), b"hello")
            .await
            .expect("attach");

        // Exactly what an unfetched attachment looks like: the row is here and
        // the chunk file is not.
        std::fs::remove_dir_all(dir.path().join("blobs")).expect("drop the chunks");

        assert!(!core.attachment_is_local(&att).expect("locality"));
        assert!(matches!(
            core.attachment_bytes(att.id).await,
            Err(AttachError::BytesNotHere { id }) if id == att.id
        ));
    }

    /// The AEAD tag is the per-chunk integrity check, so a flipped byte in the
    /// store must surface as a decrypt failure — never as corrupted plaintext.
    #[tokio::test]
    async fn a_tampered_chunk_fails_to_open() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let task = a_task(&core).await;
        let att = core
            .attach_file(
                task,
                "notes.txt".into(),
                "text/plain".into(),
                b"hello there",
            )
            .await
            .expect("attach");

        let store = BlobStore::new(core.vault_dir()).expect("store");
        let mut sealed = store
            .get_chunk(&att.blob_id, 0)
            .expect("read")
            .expect("chunk 0");
        sealed[0] ^= 0x01;
        store.put_chunk(&att.blob_id, 0, &sealed).expect("rewrite");

        assert!(matches!(
            core.attachment_bytes(att.id).await,
            Err(AttachError::Chunk(BlobChunkError::AuthFailed))
        ));
    }

    #[tokio::test]
    async fn an_empty_file_is_refused_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let task = a_task(&core).await;

        assert!(matches!(
            core.attach_file(task, "empty".into(), "text/plain".into(), b"")
                .await,
            Err(AttachError::Empty)
        ));
        assert!(matches!(
            core.query(Query::TaskAttachments(task)).await,
            Ok(QueryResult::Attachments(rows)) if rows.is_empty()
        ));
    }

    /// One byte over [`MAX_ATTACHMENT_BYTES`] is refused before anything is
    /// written, and the error names the size it refused; exactly the limit is
    /// accepted.
    #[tokio::test]
    async fn a_file_over_the_limit_is_refused_and_one_at_it_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let task = a_task(&core).await;
        let limit = usize::try_from(MAX_ATTACHMENT_BYTES).unwrap();

        let mut bytes = vec![0u8; limit + 1];
        let refused = core
            .attach_file(
                task,
                "huge.bin".into(),
                "application/octet-stream".into(),
                &bytes,
            )
            .await;
        assert!(
            matches!(refused, Err(AttachError::TooLarge { size }) if size == MAX_ATTACHMENT_BYTES + 1),
            "got {refused:?}"
        );
        assert!(matches!(
            core.query(Query::TaskAttachments(task)).await,
            Ok(QueryResult::Attachments(rows)) if rows.is_empty()
        ));
        assert!(
            core.pending_blob_uploads().unwrap().is_empty(),
            "a refused file queues no upload"
        );

        bytes.truncate(limit);
        let att = core
            .attach_file(
                task,
                "huge.bin".into(),
                "application/octet-stream".into(),
                &bytes,
            )
            .await
            .expect("a file of exactly the limit is accepted");
        assert_eq!(att.size_bytes, MAX_ATTACHMENT_BYTES);
    }

    #[tokio::test]
    async fn reading_an_unknown_or_detached_attachment_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let task = a_task(&core).await;
        let att = core
            .attach_file(task, "notes.txt".into(), "text/plain".into(), b"hello")
            .await
            .expect("attach");

        // A task id is not an attachment id.
        assert!(matches!(
            core.attachment_bytes(task).await,
            Err(AttachError::NotFound(_))
        ));

        core.submit(Command::DetachFile(att.id))
            .await
            .expect("detach");
        assert!(matches!(
            core.attachment_bytes(att.id).await,
            Err(AttachError::NotFound(_))
        ));
    }

    /// How many blobs have chunks in the store.
    fn blobs_on_disk(core: &Core) -> usize {
        core.blob_store().unwrap().held_blobs().unwrap().len()
    }

    fn rows(core: &Core, table: &str) -> i64 {
        core.db()
            .conn()
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    fn a_new(parent: EntityRef, size_bytes: u64) -> NewAttachment {
        NewAttachment {
            parent,
            filename: "film.mov".into(),
            mime_type: "video/quicktime".into(),
            size_bytes,
            preview: AttachPreview::default(),
        }
    }

    /// Reads `good` bytes and then fails.
    struct FailsAfter {
        good: usize,
    }
    impl Read for FailsAfter {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(self.good);
            if n == 0 {
                return Err(std::io::Error::other("the card was pulled out"));
            }
            self.good -= n;
            buf[..n].fill(7);
            Ok(n)
        }
    }

    /// An attach that fails leaves nothing: not the chunks it had written,
    /// not a row, whether the file, its size or the task was at fault.
    #[tokio::test]
    async fn a_failed_attach_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let task = a_task(&core).await;
        let size = CHUNK_PLAINTEXT_LEN as u64 * 3;

        let mut broken = FailsAfter {
            good: CHUNK_PLAINTEXT_LEN * 2,
        };
        assert!(matches!(
            core.attach_from(a_new(task, size), &mut broken).await,
            Err(AttachError::File(_))
        ));
        for len in [CHUNK_PLAINTEXT_LEN * 2, CHUNK_PLAINTEXT_LEN * 3 + 1] {
            assert!(matches!(
                core.attach_from(a_new(task, size), &mut &vec![7u8; len][..])
                    .await,
                Err(AttachError::Changed)
            ));
        }
        // A task there is not: the bytes are fine and the op is refused.
        let nowhere = EntityRef::new(sunrise_id::EntityKind::Task, [9; 16]);
        assert!(core
            .attach_file(nowhere, "a".into(), "text/plain".into(), b"bytes")
            .await
            .is_err());

        assert_eq!(blobs_on_disk(&core), 0);
        for table in ["attachments", "blob_uploads", "blob_cache", "blob_staging"] {
            assert_eq!(rows(&core, table), 0, "{table}");
        }
    }

    /// The attachment and its upload are written together: when the upload
    /// cannot be queued there is no attachment either, rather than one whose
    /// bytes never leave this device.
    #[tokio::test]
    async fn an_attachment_is_never_recorded_without_its_upload() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let task = a_task(&core).await;
        let ops = rows(&core, "ops");
        core.db()
            .conn()
            .execute_batch(
                "CREATE TRIGGER no_uploads BEFORE INSERT ON blob_uploads
                 BEGIN SELECT RAISE(ABORT, 'the disk is full'); END;",
            )
            .unwrap();
        core.attach_file(task, "a".into(), "text/plain".into(), b"bytes")
            .await
            .unwrap_err();
        assert_eq!(rows(&core, "attachments"), 0);
        assert_eq!(rows(&core, "ops"), ops);
        assert_eq!(blobs_on_disk(&core), 0);
    }

    /// Dropping the future, which is how a client cancels, is a failed attach
    /// like any other.
    #[tokio::test]
    async fn an_attach_that_is_dropped_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let task = a_task(&core).await;
        let bytes = vec![1u8; CHUNK_PLAINTEXT_LEN * 3];
        {
            let mut reader = &bytes[..];
            let attach = core.attach_from(a_new(task, bytes.len() as u64), &mut reader);
            let mut attach = std::pin::pin!(attach);
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            assert!(attach.as_mut().poll(&mut cx).is_pending());
            assert_eq!(blobs_on_disk(&core), 1, "it had begun");
        }
        assert_eq!(blobs_on_disk(&core), 0);
        assert_eq!(rows(&core, "blob_staging"), 0);
    }

    /// A process that ended in the middle of an attach left its chunks and
    /// said so first. The next launch deletes them.
    #[tokio::test]
    async fn what_a_crash_left_of_an_attach_is_deleted_at_launch() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let task = a_task(&core).await;
        let kept = core
            .attach_file(task, "a".into(), "text/plain".into(), b"bytes")
            .await
            .unwrap();
        core.db()
            .conn()
            .execute(
                "INSERT INTO blob_staging (blob_id, created_at_ms) VALUES (?, 0)",
                [&[9u8; 16][..]],
            )
            .unwrap();
        core.blob_store()
            .unwrap()
            .put_chunk(&[9; 16], 0, b"half a file")
            .unwrap();
        drop(core);

        let core = open_vault(dir.path()).await;
        assert_eq!(blobs_on_disk(&core), 1);
        assert_eq!(rows(&core, "blob_staging"), 0);
        assert!(core.attachment_is_local(&kept).unwrap());
    }

    /// Writing to a file is the same bytes as reading it whole, and a writer
    /// that fails is the caller's file failing.
    #[tokio::test]
    async fn an_attachment_is_written_out_a_chunk_at_a_time() {
        struct Pieces(Vec<usize>);
        impl Write for Pieces {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.push(buf.len());
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        struct Full;
        impl Write for Full {
            fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("no space left"))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let task = a_task(&core).await;
        let bytes = vec![3u8; CHUNK_PLAINTEXT_LEN * 2 + 5];
        let att = core
            .attach_file(task, "a".into(), "text/plain".into(), &bytes)
            .await
            .unwrap();
        let mut pieces = Pieces(Vec::new());
        assert_eq!(
            core.write_attachment_to(att.id, &mut pieces).await.unwrap(),
            bytes.len() as u64
        );
        assert_eq!(pieces.0, [CHUNK_PLAINTEXT_LEN, CHUNK_PLAINTEXT_LEN, 5]);
        assert!(matches!(
            core.write_attachment_to(att.id, &mut Full).await,
            Err(AttachError::File(_))
        ));
    }
}
