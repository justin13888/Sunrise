//! Getting an attachment's bytes off this device.
//!
//! # Where the upload is driven from, and why not the write path
//!
//! From the **sync driver**, never from the attach itself. The transaction
//! that writes the attachment writes a row into `blob_uploads`
//! ([`queue_upload`]), and [`upload_queued_blobs`], which the driver runs, is
//! what talks to the relay. Attaching has to work offline, a 100 MB file over
//! a phone link is not something to await under a file picker, and the row
//! survives the process, so an upload interrupted by a crash is picked up at
//! the next launch.
//!
//! # What an interrupted upload costs
//!
//! One chunk. An attempt first asks the relay which chunks the upload it
//! reserved already holds, and sends the others. The reserved id is persisted
//! before the first chunk leaves, so even a crash resumes under it.
//!
//! *A finalize whose answer never arrived.* The relay no longer has the upload
//! open, because it committed it. The next attempt asks for the blob by the
//! name every other device will use, and finding it there is the commit.
//! Finding neither, the upload was swept, and it starts over under a new id.
//!
//! *A relay that limits how much this account may send.* A chunk refused for
//! the rate waits as long as the relay asked and is sent again, within
//! [`RATE_LIMIT_WAIT_TOTAL`] an attempt. An attempt that ends there has still
//! left its chunks, so any budget that takes a chunk at a time takes the whole
//! file in the end, however far below the file's size it is.
//!
//! # An upload that keeps failing
//!
//! It is never given up: until the relay has the bytes this device may hold
//! the only copy. It waits longer each time instead, on the row's own
//! `attempts` and `last_attempt_ms`, so the schedule survives a restart. A
//! refusal of the upload climbs to one attempt an hour. A failure that says
//! nothing about the file (the link dropped, the relay was busy or signed this
//! device out) stops at about five minutes, so a device back on a good network
//! is not left waiting. An attempt that moved chunks is not failing, whatever
//! ended it, and goes back to the shortest wait. The queue is read by who has
//! waited longest, so uploads the relay refuses take turns with the rest
//! rather than holding every slot of a drain.
//!
//! What the last attempt ended with is kept on the row (`last_error`), and is
//! how a client says why a file is still only here
//! ([`Core::attachment_upload_hold`]).
//!
//! # A file removed before it left
//!
//! Its row is skipped while nothing live names the blob, and an attempt under
//! way stops at its next chunk. The row stays: undoing the removal sends the
//! file after all. `crate::blob_removal` takes it away with the bytes.

use std::collections::HashSet;
use std::time::Duration;

use rusqlite::{params, Connection};
use sunrise_domain::Attachment;
use sunrise_error::{ErrorCode, ErrorKind};
use sunrise_id::{EntityKind, EntityRef};
use sunrise_sync::{Transport, TransportError};

use crate::attach::AttachError;
use crate::blob_cache::BlobRef;
use crate::blob_removal::removed_sql;
use crate::blob_transfer::{
    wait_out_limit, TransferDirection, Transferring, RATE_LIMIT_WAIT_TOTAL,
};
use crate::bytes::{hex_short, to16, to32};
use crate::core::{Core, CoreError};

/// How many queued blobs are read at a time. They are sent one after another:
/// the constraint is the link, and four files racing each other over one
/// connection finish no sooner than four in a row and make the first of them
/// finish four times later.
pub(crate) const MAX_UPLOADS_PER_DRAIN: usize = 4;

/// The wait after an upload's first failed attempt, doubled by each one after.
const UPLOAD_RETRY_BASE_DELAY_MS: i64 = 5_000;

/// The longest wait between two attempts at one upload, reached only by one
/// the relay keeps refusing.
const UPLOAD_RETRY_MAX_DELAY_MS: i64 = 60 * 60 * 1_000;

/// The attempt count a failure that is not about the file stops at: a wait of
/// 320 seconds. Such a failure also brings a higher count back down to this.
const UPLOAD_LINK_FAILURE_LEVEL: u32 = 7;

/// The `attempts` of a row that names no blob, which is never offered. No
/// count of real failures reaches it.
const UPLOAD_ROW_CORRUPT: u32 = u32::MAX;

/// Why a file attached here has not reached the relay, when the relay said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadHold {
    /// The relay limits how much this account may send in a minute. The upload
    /// goes on by itself, from where it stopped.
    RelayLimit,
    /// The relay refused the file. It is offered again, less and less often.
    Refused,
}

/// One row of `blob_uploads`: a sealed blob that has not reached the relay.
#[derive(Debug, Clone)]
pub(crate) struct PendingUpload {
    /// This vault's blob id — the name the chunks are stored under locally, and
    /// the AAD the chunks were sealed with. Not the relay's id.
    pub blob_id: [u8; 16],
    /// The Stream the parent task belongs to, for `init`.
    pub stream_id: [u8; 16],
    /// How many sealed chunks to send.
    pub chunk_count: u32,
    /// The file's size, for `init`'s advisory size check.
    pub size_bytes: u64,
    /// BLAKE3 over the concatenated ciphertext: `finalize`'s `content_hash`,
    /// and in its first half the name the relay commits the blob under.
    pub ciphertext_hash: [u8; 32],
    /// The upload id `init` handed back, once it has.
    ///
    /// The row's `attempts` column is deliberately *not* carried here. The
    /// driver never branches on it — [`Core::pending_blob_uploads`] has already
    /// applied the retry delay in SQL, so a row that reaches the driver is by
    /// construction one it should try — and a copy the driver could read but
    /// must not act on is an invitation to a second, disagreeing schedule.
    pub upload_id: Option<String>,
}

impl PendingUpload {
    fn relay_id(&self) -> [u8; 16] {
        let mut id = [0u8; 16];
        id.copy_from_slice(&self.ciphertext_hash[..16]);
        id
    }
}

/// How one attempt failed, and whether it left the relay with chunks it did
/// not have before.
struct Failed {
    error: TransportError,
    moved: bool,
}

/// Queue one sealed blob of the attachment on `parent` for upload: its
/// original, or its thumbnail, which is a blob of its own (ADR-0053 §2).
///
/// `INSERT OR IGNORE`, so queueing the same blob twice does not reset an
/// upload already in progress.
///
/// # Errors
/// Storage failures.
pub(crate) fn queue_upload(
    conn: &Connection,
    parent: EntityRef,
    blob: &BlobRef,
    ciphertext_hash: &[u8; 32],
    now_ms: i64,
) -> rusqlite::Result<()> {
    // The key domain the parent task lives in: its Stream's, or the private
    // domain's for a task with none (ADR-0046 §2). `init` only checks that the
    // field is non-empty — the relay stores nothing keyed by it — but sending
    // the real one keeps the request honest and matches what the op it
    // describes was routed under.
    let stream_id: Option<Vec<u8>> = conn
        .query_row(
            "SELECT stream_id FROM tasks WHERE id = ?",
            params![&parent.bytes()[..]],
            |r| r.get::<_, Option<Vec<u8>>>(0),
        )
        .ok()
        .map(|s| s.unwrap_or_else(|| sunrise_domain::PRIVATE_DOMAIN_BYTES.to_vec()));
    conn.execute(
        "INSERT OR IGNORE INTO blob_uploads
         (blob_id, stream_id, chunk_count, size_bytes, ciphertext_hash, created_at_ms)
         VALUES (?, ?, ?, ?, ?, ?)",
        params![
            &blob.blob_id[..],
            stream_id.unwrap_or_else(|| vec![0u8; 16]),
            blob.chunk_count,
            i64::try_from(blob.size_bytes).unwrap_or(i64::MAX),
            &ciphertext_hash[..],
            now_ms,
        ],
    )?;
    Ok(())
}

impl Core {
    /// Blobs this device has sealed, not yet uploaded, and is due to try, the
    /// one that has waited longest first. One whose attachments have all been
    /// removed is not among them.
    ///
    /// A row that failed is skipped until its delay has passed, so it costs a
    /// drain nothing in between. A last attempt in the future is a clock that
    /// was set back, and reads as due rather than waiting out the skew.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn pending_blob_uploads(&self) -> Result<Vec<PendingUpload>, CoreError> {
        let now_ms = i64::try_from(self.now_ms()).unwrap_or(i64::MAX);
        let db = self.db();
        let mut stmt = db.conn().prepare(&format!(
            "SELECT u.blob_id, u.stream_id, u.chunk_count, u.size_bytes, u.ciphertext_hash,
                    u.upload_id
             FROM blob_uploads u
             WHERE u.attempts < ?1
               AND (u.last_attempt_ms IS NULL
                    OR u.last_attempt_ms > ?2
                    OR ?2 - u.last_attempt_ms
                       >= MIN(?3 << MIN(MAX(u.attempts - 1, 0), 16), ?4))
               AND NOT {}
             ORDER BY COALESCE(u.last_attempt_ms, u.created_at_ms) ASC, u.blob_id ASC
             LIMIT ?5",
            removed_sql("u.blob_id")
        ))?;
        let rows = stmt
            .query_map(
                params![
                    i64::from(UPLOAD_ROW_CORRUPT),
                    now_ms,
                    UPLOAD_RETRY_BASE_DELAY_MS,
                    UPLOAD_RETRY_MAX_DELAY_MS,
                    i64::try_from(MAX_UPLOADS_PER_DRAIN).unwrap_or(i64::MAX)
                ],
                |r| {
                    Ok((
                        r.get::<_, Vec<u8>>(0)?,
                        r.get::<_, Vec<u8>>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, Vec<u8>>(4)?,
                        r.get::<_, Option<String>>(5)?,
                    ))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        let mut out = Vec::with_capacity(rows.len());
        for (blob_id, stream_id, chunk_count, size_bytes, ciphertext_hash, upload_id) in rows {
            let (Some(id), Some(stream), Some(hash)) =
                (to16(&blob_id), to16(&stream_id), to32(&ciphertext_hash))
            else {
                // A wrong-width column is a corrupt row, not an id to pad
                // (`to16`'s doc). It is marked corrupt rather than
                // skipped, so it leaves the `LIMIT` window instead of taking a
                // slot in every drain, and the row stays inspectable.
                let (reason, n_bytes) = if to16(&blob_id).is_none() {
                    ("blob_id", blob_id.len())
                } else if to16(&stream_id).is_none() {
                    ("stream_id", stream_id.len())
                } else {
                    ("ciphertext_hash", ciphertext_hash.len())
                };
                tracing::warn!(
                    ev = "sync.blob.upload_row_corrupt",
                    reason = reason,
                    n_bytes = n_bytes,
                    "a queued upload's row holds a column of the wrong width; \
                     it is marked corrupt and not uploaded"
                );
                db.conn().execute(
                    "UPDATE blob_uploads SET attempts = ? WHERE blob_id = ?",
                    params![i64::from(UPLOAD_ROW_CORRUPT), &blob_id[..]],
                )?;
                continue;
            };
            out.push(PendingUpload {
                blob_id: id,
                stream_id: stream,
                chunk_count: chunk_count.try_into().unwrap_or(0),
                size_bytes: size_bytes.try_into().unwrap_or(0),
                ciphertext_hash: hash,
                upload_id,
            });
        }
        Ok(out)
    }

    /// Whether any upload is queued that a later pass could send.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn uploads_waiting(&self) -> Result<bool, CoreError> {
        Ok(self.db().conn().query_row(
            &format!(
                "SELECT EXISTS (SELECT 1 FROM blob_uploads u
                                WHERE u.attempts < ? AND NOT {})",
                removed_sql("u.blob_id")
            ),
            [i64::from(UPLOAD_ROW_CORRUPT)],
            |r| r.get(0),
        )?)
    }

    /// Remember the upload id `init` reserved.
    ///
    /// Written *before* the first chunk goes out, so a crash between `init` and
    /// the first `PUT` still leaves the retry re-using that id rather than
    /// minting a second one.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn record_blob_upload_id(
        &self,
        blob_id: &[u8; 16],
        upload_id: &str,
    ) -> Result<(), CoreError> {
        self.db().conn().execute(
            "UPDATE blob_uploads SET upload_id = ? WHERE blob_id = ?",
            params![upload_id, &blob_id[..]],
        )?;
        Ok(())
    }

    /// Drop a reserved upload id, so the next attempt calls `init` again: the
    /// relay refused the id itself, or no longer has it.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn forget_blob_upload_id(&self, blob_id: &[u8; 16]) -> Result<(), CoreError> {
        self.db().conn().execute(
            "UPDATE blob_uploads SET upload_id = NULL WHERE blob_id = ?",
            params![&blob_id[..]],
        )?;
        Ok(())
    }

    /// Record an attempt that ended in `error` and return the new count, which
    /// decides how long the next one waits.
    ///
    /// `moved` is whether it left the relay with chunks it did not have. One
    /// that did starts the count again. Otherwise a failure that says nothing
    /// about the file stops the count at [`UPLOAD_LINK_FAILURE_LEVEL`].
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn note_blob_upload_attempt(
        &self,
        blob_id: &[u8; 16],
        error: &TransportError,
        moved: bool,
    ) -> Result<u32, CoreError> {
        let now_ms = i64::try_from(self.now_ms()).unwrap_or(i64::MAX);
        let ceiling = if moved {
            1
        } else if refuses_this(error) {
            UPLOAD_ROW_CORRUPT - 1
        } else {
            UPLOAD_LINK_FAILURE_LEVEL
        };
        let code = match error {
            TransportError::Server { code, .. } => code,
            _ => ErrorCode::SyncNetworkUnavailable.as_str(),
        };
        let attempts: i64 = self.db().conn().query_row(
            "UPDATE blob_uploads
             SET attempts = MIN(attempts + 1, ?), last_attempt_ms = ?, last_error = ?
             WHERE blob_id = ? RETURNING attempts",
            params![i64::from(ceiling), now_ms, code, &blob_id[..]],
            |r| r.get(0),
        )?;
        Ok(u32::try_from(attempts).unwrap_or(u32::MAX))
    }

    /// Whether `blob_id` is queued for upload, whatever its attempts.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn blob_upload_queued(&self, blob_id: &[u8; 16]) -> Result<bool, CoreError> {
        Ok(self.db().conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM blob_uploads WHERE blob_id = ?)",
            params![&blob_id[..]],
            |r| r.get(0),
        )?)
    }

    /// What the relay said about the last attempt to upload `att`, for a file
    /// that is still only here ([`Core::attachment_upload_pending`]). `None`
    /// when it was not tried yet, or when the relay was not the reason.
    ///
    /// # Errors
    ///
    /// The vault being closed, or a storage read error.
    pub fn attachment_upload_hold(
        &self,
        att: &Attachment,
    ) -> Result<Option<UploadHold>, AttachError> {
        self.ensure_open()?;
        let code: Option<String> = self
            .db()
            .conn()
            .query_row(
                "SELECT last_error FROM blob_uploads WHERE blob_id = ?
                 UNION ALL SELECT NULL LIMIT 1",
                params![&att.blob_id[..]],
                |r| r.get(0),
            )
            .map_err(CoreError::from)?;
        Ok(match code.as_deref().and_then(ErrorCode::from_wire_str) {
            Some(ErrorCode::RateLimited) => Some(UploadHold::RelayLimit),
            Some(code) if refuses_a_file(code) => Some(UploadHold::Refused),
            _ => None,
        })
    }

    /// Forget an upload the relay has committed.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn clear_blob_upload(&self, blob_id: &[u8; 16]) -> Result<(), CoreError> {
        self.db().conn().execute(
            "DELETE FROM blob_uploads WHERE blob_id = ?",
            params![&blob_id[..]],
        )?;
        Ok(())
    }

    /// The attachment whose original is `blob_id`: the live one, where a
    /// removed one names it too. `None` for a thumbnail.
    fn attachment_of_blob(&self, blob_id: &[u8; 16]) -> Option<EntityRef> {
        self.db()
            .conn()
            .query_row(
                "SELECT id FROM attachments WHERE blob_id = ? ORDER BY deleted, id LIMIT 1",
                params![&blob_id[..]],
                |r| r.get::<_, Vec<u8>>(0),
            )
            .ok()
            .and_then(|raw| to16(&raw))
            .map(|id| EntityRef::new(EntityKind::Attachment, id))
    }
}

/// Upload what is queued and due, one blob after another.
///
/// `Ok(true)` when there was something to try, so a caller that wants the
/// queue empty asks again. `Err(())` means this transport has no blob API.
pub(crate) async fn upload_queued_blobs<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
) -> Result<bool, ()> {
    let Ok(pending) = core.pending_blob_uploads() else {
        return Ok(false);
    };
    let tried = !pending.is_empty();
    for row in pending {
        match upload_one_blob(core, transport, &row).await {
            Ok(()) => {}
            Err(Failed {
                error: TransportError::Unsupported,
                ..
            }) => return Err(()),
            Err(Failed { error, moved }) => {
                // Uncounted, the row would be due again at once.
                let Ok(attempts) = core.note_blob_upload_attempt(&row.blob_id, &error, moved)
                else {
                    return Ok(false);
                };
                // A refusal about the upload *id* is the one thing re-using it
                // cannot survive, so this is where the id is dropped and a
                // fresh `init` is allowed. So is a `finalize` that found a
                // held chunk damaged: the transport reads its
                // `BLOB_HASH_MISMATCH` as this code too. Anything else — a dropped
                // connection, a 5xx, a refused signature — keeps it, and with
                // it every chunk the relay already holds.
                if matches!(&error, TransportError::Server { code, .. }
                    if *code == ErrorCode::SyncOpInvalid.as_str())
                {
                    let _ = core.forget_blob_upload_id(&row.blob_id);
                }
                tracing::warn!(
                    ev = "sync.blob.upload_failed",
                    err_code = "SYNC_NETWORK_UNAVAILABLE",
                    err_kind = "transient",
                    retryable = true,
                    blob_h = hex_short(&row.blob_id),
                    attempt = attempts,
                    cause = %error,
                    "an attachment's bytes have not reached the relay"
                );
            }
        }
    }
    Ok(tried)
}

/// Whether `e` is the relay refusing this request, as opposed to a failure any
/// other would have met: a dropped link, a busy or failing relay, or a
/// credential it no longer takes.
pub(crate) fn refuses_this(e: &TransportError) -> bool {
    let TransportError::Server { code, .. } = e else {
        return false;
    };
    ErrorCode::from_wire_str(code).is_some_and(refuses_a_file)
}

fn refuses_a_file(code: ErrorCode) -> bool {
    !matches!(
        code,
        ErrorCode::AuthTokenInvalid
            | ErrorCode::AuthDeviceRevoked
            | ErrorCode::AuthDeviceSigInvalid
    ) && matches!(code.default_kind(), ErrorKind::User | ErrorKind::Permanent)
}

/// Send one chunk, waiting out the relay's rate limit while `patience` lasts.
pub(crate) async fn put_chunk_within_budget<T: Transport + ?Sized>(
    transport: &mut T,
    upload_id: &str,
    idx: u32,
    chunk: &[u8],
    patience: &mut Duration,
) -> Result<(), TransportError> {
    loop {
        match transport.blob_put_chunk(upload_id, idx, chunk).await {
            Ok(()) => return Ok(()),
            Err(e) => wait_out_limit(e, patience).await?,
        }
    }
}

/// The upload `row` is sent under and the chunks the relay already holds for
/// it, or `None` when the blob turns out to be committed.
async fn open_upload<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    row: &PendingUpload,
) -> Result<Option<(String, HashSet<u32>)>, TransportError> {
    if let Some(id) = &row.upload_id {
        match transport.blob_upload_status(id).await {
            Ok(Some(held)) => return Ok(Some((id.clone(), held.into_iter().collect()))),
            // Not asked and not known are the same here: send every chunk,
            // which the relay takes twice without complaint.
            Err(TransportError::Unsupported) => return Ok(Some((id.clone(), HashSet::new()))),
            Err(e) => return Err(e),
            Ok(None) => {}
        }
        match transport.blob_restore(&row.relay_id()).await {
            Ok(answer) if answer.held => return Ok(None),
            Ok(_) | Err(TransportError::Unsupported) => {}
            Err(e) => return Err(e),
        }
        core.forget_blob_upload_id(&row.blob_id)
            .map_err(|e| TransportError::Protocol(e.to_string()))?;
    }
    let id = transport
        .blob_init(&row.stream_id, row.chunk_count, row.size_bytes)
        .await?;
    core.record_blob_upload_id(&row.blob_id, &id)
        .map_err(|e| TransportError::Protocol(e.to_string()))?;
    Ok(Some((id, HashSet::new())))
}

/// One blob, all the way to a committed relay-side copy.
async fn upload_one_blob<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    row: &PendingUpload,
) -> Result<(), Failed> {
    let mut moved = false;
    match send_blob(core, transport, row, &mut moved).await {
        Ok(()) => Ok(()),
        Err(error) => Err(Failed { error, moved }),
    }
}

async fn send_blob<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    row: &PendingUpload,
    moved: &mut bool,
) -> Result<(), TransportError> {
    // This device's disk failing is nothing the relay did, but it ends the
    // attempt the same way: the row stays, and a later attempt reads again.
    let local = |e: &dyn std::fmt::Display| TransportError::Protocol(e.to_string());
    let store = core.blob_store().map_err(|e| local(&e))?;
    if !store
        .has_all(&row.blob_id, row.chunk_count)
        .map_err(|e| local(&e))?
    {
        abandon(core, row);
        return Ok(());
    }

    let progress = Transferring::start(
        core,
        row.blob_id,
        core.attachment_of_blob(&row.blob_id),
        row.size_bytes,
        TransferDirection::Upload,
    );
    if let Some((upload_id, held)) = open_upload(core, transport, row).await? {
        // The hash of each chunk, which `finalize` names: 32 bytes a chunk is
        // all of the file this holds at once, beside the one being sent.
        let mut hashes: Vec<[u8; 32]> = Vec::new();
        let mut patience = RATE_LIMIT_WAIT_TOTAL;
        let mut done = u32::try_from(held.len()).unwrap_or(u32::MAX);
        progress.at(done);
        for idx in 0..row.chunk_count {
            // Removed since the last chunk: whoever is sending it no longer
            // wants it sent. The row stays for an undo.
            if core.blob_is_removed(&row.blob_id).map_err(|e| local(&e))? {
                return Ok(());
            }
            let Some(chunk) = store.get_chunk(&row.blob_id, idx).map_err(|e| local(&e))? else {
                abandon(core, row);
                return Ok(());
            };
            hashes.push(sunrise_crypto::ciphertext_hash(std::iter::once(
                chunk.as_slice(),
            )));
            if !held.contains(&idx) {
                put_chunk_within_budget(transport, &upload_id, idx, &chunk, &mut patience).await?;
                *moved = true;
                done += 1;
                progress.at(done);
            }
        }
        let commit = transport
            .blob_finalize(&upload_id, &row.ciphertext_hash, &hashes)
            .await?;
        // The relay content-addresses by the hash this device computed while
        // sealing, so the committed id is one this device already predicted —
        // and every other device predicts the same one from the same op. A
        // disagreement would mean the two sides hashed different bytes, which
        // `finalize` should have refused, so it is logged rather than trusted.
        if commit.blob_id != row.relay_id() {
            tracing::warn!(
                ev = "sync.blob.upload_id_unexpected",
                blob_h = hex_short(&row.blob_id),
                "the relay committed this blob under an address no reader will ask for"
            );
        }
    }

    // Before `progress` goes: its going is what tells clients to look again,
    // and what they look at is this row.
    let _ = core.clear_blob_upload(&row.blob_id);
    drop(progress);
    tracing::info!(
        ev = "sync.blob.uploaded",
        blob_h = hex_short(&row.blob_id),
        n_chunks = row.chunk_count,
        "an attachment's bytes are on the relay and readable by this account's other devices"
    );
    Ok(())
}

/// The chunks are not on this disk. Nothing can be uploaded and no number of
/// retries will change that, so the row goes rather than consuming a slot in
/// every drain for the life of the vault.
fn abandon(core: &Core, row: &PendingUpload) {
    let _ = core.clear_blob_upload(&row.blob_id);
    tracing::warn!(
        ev = "sync.blob.upload_abandoned",
        blob_h = hex_short(&row.blob_id),
        "a queued attachment's chunks are missing locally; nothing to upload"
    );
}

#[cfg(test)]
mod tests;
