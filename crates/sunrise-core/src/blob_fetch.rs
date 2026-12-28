//! Fetching one named attachment because a person asked for it.
//!
//! [`crate::blob_sync`] carries the *unasked* half of
//! `docs/02-domain/attachments.md` §Lazy fetch: "Default auto-fetch threshold:
//! 10 MiB. Smaller attachments fetch silently on first view." It implements
//! that sentence as a `WHERE` clause — `attachments_awaiting_bytes` hands the
//! driver the attachments under the threshold and never mentions the rest — and
//! stopped there, because the next sentence names a client surface that did not
//! exist:
//!
//! > Larger attachments show an inline placeholder with file name, size, and a
//! > "Download" button. The "Cancel" button during transfer aborts and marks
//! > the attachment `partial: true` in cache.
//!
//! With the button unbuilt and the threshold enforced, an attachment over
//! 10 MiB was not *slow* to reach a second device. It was unreachable there:
//! the ciphertext sat on the relay, the metadata sat in the vault, and no code
//! path in the workspace joined them (issue #227). This module is that path.
//!
//! # Why this is a durable request and not a call
//!
//! Because the transport belongs to somebody else. The driver task owns the
//! ones this client has, and owns them by `&mut` — so a request made from a UI
//! thread cannot reach the relay except by crossing a task boundary. The two
//! candidates for that crossing are a channel and a table, and the table wins
//! for the reason [`crate::blob_upload`] gives about uploads, read in the other
//! direction: a 100 MB download over a link that drops has to survive the drop,
//! because the alternative is a user who pressed Download, watched nothing
//! happen, and must now find the attachment again. A row also survives the
//! process, so a request made on a train is still a request when the app
//! reopens.
//!
//! So: [`Core::fetch_attachment`] writes a `blob_fetches` row, pokes the
//! driver, and waits for the answer on a broadcast. [`drain_requested`] is what
//! the driver runs.
//!
//! # What the threshold means here
//!
//! Nothing. [`requested_blob_fetches`](Core::requested_blob_fetches) has no
//! size predicate at all, and that is the whole feature:
//! `AUTO_FETCH_MAX_BYTES` is a policy about what this device fetches
//! **without being asked**, and there is nothing unasked about a row in this
//! table. Re-applying it here would reproduce the defect with an extra table
//! in front of it.
//!
//! # Cancellation
//!
//! Two halves, and they are separate because they answer to different clocks.
//!
//! The **durable** half is [`Core::cancel_attachment_fetch`]: it moves the row
//! to `partial` — the document's word — and publishes the outcome, so the
//! waiting client is released immediately whether or not a driver is running or
//! reachable. A Cancel button that only works while the relay is answering is
//! not a Cancel button.
//!
//! The **live** half is a flag the driver is watching. Aborting a transfer
//! means dropping its future, and [`or_cancelled`] is the select that does so.
//! That is safe at any point, because [`crate::blob_transfer::download`] writes
//! one verified chunk at a time.
//!
//! The chunks that arrived stay. Asking again goes on from them, whether the
//! transfer was cancelled, ran out of attempts, or was cut off with the
//! process; and until somebody does, they are in the cache's index, so the
//! limit and Clear cache cover them (`crate::blob_cache`).

use std::collections::HashSet;
use std::future::Future;

use parking_lot::Mutex;
use tokio::sync::{broadcast, Notify};

use crate::attach::AttachError;
use crate::blob_cache::BlobRef;
use crate::blob_sync::MAX_FETCHES_PER_DRAIN;
use crate::blob_transfer::{download, DownloadError, Downloaded, TransferDirection, Transferring};
use crate::bytes::hex_short;
use crate::core::{Core, CoreError};
use crate::engine::read_attachment;
use crate::events::{AttachmentFetch, AttachmentFetchOutcome, AttachmentFetchState};
use sunrise_domain::Attachment;
use sunrise_id::EntityRef;
use sunrise_sync::{Transport, TransportError};

/// The most outstanding requests one drain reads. Each is a person's press of
/// a button, so this bounds a table nobody could fill.
const MAX_REQUEST_SCAN: i64 = 512;

/// How many times in a row one requested fetch may bring nothing before the request is parked as
/// `partial` and the waiting client is told.
///
/// An upload has no such ceiling, because this device may hold the only copy;
/// a download can be asked for again, and a person is watching this one. The
/// commonest reason a first attempt answers `404` is that the *uploading*
/// device has not finished yet, and that resolves on its own within seconds —
/// so a request that gave up on the first refusal would show a failure to the
/// user for a download that was about to work. Ten attempts is long enough to
/// cover that and short enough that a blob the relay does not have stops being
/// asked for — but only because the attempts are spaced by
/// [`fetch_retry_delay_ms`]. A drain runs on every inbound batch, every local
/// submit and every resync tick, so counted per drain the ten could be spent
/// in half a second, well inside the upload they were meant to wait out.
pub(crate) const MAX_FETCH_ATTEMPTS: u32 = 10;

/// The wait after a requested fetch's first failed attempt before the next.
///
/// Doubles with each further failure up to [`FETCH_RETRY_MAX_DELAY_MS`], so
/// [`MAX_FETCH_ATTEMPTS`] spans about two minutes from the first refusal to the
/// request being parked: seconds of retrying for the ordinary case of an upload
/// still in flight, and minutes for a large one from a slow link.
const FETCH_RETRY_BASE_DELAY_MS: u64 = 500;

/// The longest wait between two attempts at a requested fetch.
///
/// Equal to the production resync interval, the backstop that drains when
/// nothing else does, so the cap never asks for a drain that would not happen.
const FETCH_RETRY_MAX_DELAY_MS: u64 = 30_000;

/// How long after its `attempts`-th failure a requested fetch waits before the
/// next attempt. Zero for a request that has not failed yet.
fn fetch_retry_delay_ms(attempts: u32) -> u64 {
    match attempts {
        0 => 0,
        // Past sixteen doublings the cap has long since won; stopping the
        // shift there keeps it from carrying bits off the top.
        n => (FETCH_RETRY_BASE_DELAY_MS << (n - 1).min(16)).min(FETCH_RETRY_MAX_DELAY_MS),
    }
}

/// Whether a request that has failed `attempts` times, the last at
/// `last_attempt_ms`, is due another attempt at `now_ms`.
///
/// A clock that went backwards reads as due: a request stuck behind a stamp in
/// the future would wait out the skew, with a person watching it.
fn fetch_retry_due(attempts: u32, last_attempt_ms: Option<i64>, now_ms: i64) -> bool {
    let Some(last) = last_attempt_ms else {
        return true;
    };
    match u64::try_from(now_ms.saturating_sub(last)) {
        Ok(elapsed) => elapsed >= fetch_retry_delay_ms(attempts),
        Err(_) => true,
    }
}

/// How many broadcast outcomes a slow subscriber may fall behind before it is
/// lagged.
///
/// Small on purpose: a client waiting in [`Core::fetch_attachment`] is awaiting
/// one event, and [`Core::fetch_attachment`] re-reads the durable state on
/// `Lagged` rather than trusting the channel — so the buffer is a latency
/// optimisation, not the mechanism.
const OUTCOME_BUFFER: usize = 32;

/// The row state a `blob_fetches` row is in while the driver should act on it.
const STATE_REQUESTED: &str = "requested";

/// `docs/02-domain/attachments.md` §Lazy fetch's `partial: true`.
const STATE_PARTIAL: &str = "partial";

/// The live half of a fetch request: who has been cancelled, and who is
/// listening for outcomes.
///
/// Held by [`Core`] and shared with the driver task. Deliberately not part of
/// `SyncShared`: this outlives any one session — a request survives a
/// reconnect — and `SyncShared` is scoped to the driver's own state.
#[derive(Debug)]
pub(crate) struct BlobFetchSignals {
    /// Attachments a client has asked to stop fetching.
    ///
    /// A set rather than a single id because two panes can be downloading two
    /// attachments, and the driver is the only thing that knows which one it is
    /// mid-transfer on.
    cancelled: Mutex<HashSet<EntityRef>>,
    /// Woken on every cancellation. Level-triggered by convention: a waiter
    /// re-reads [`BlobFetchSignals::cancelled`] after being woken rather than
    /// treating the wake as the message.
    cancel: Notify,
    /// Finished fetches, for whoever is waiting on one.
    outcomes: broadcast::Sender<AttachmentFetch>,
}

impl BlobFetchSignals {
    /// A fresh set of signals with nothing cancelled and nobody listening.
    pub(crate) fn new() -> Self {
        let (outcomes, _) = broadcast::channel(OUTCOME_BUFFER);
        Self {
            cancelled: Mutex::new(HashSet::new()),
            cancel: Notify::new(),
            outcomes,
        }
    }

    /// Listen for finished fetches.
    pub(crate) fn subscribe(&self) -> broadcast::Receiver<AttachmentFetch> {
        self.outcomes.subscribe()
    }

    /// Announce a finished fetch. Best-effort: nobody listening is the ordinary
    /// case for a fetch nothing is waiting on.
    fn publish(&self, attachment: EntityRef, outcome: AttachmentFetchOutcome) {
        let _ = self.outcomes.send(AttachmentFetch {
            attachment,
            outcome,
        });
    }

    /// Ask any transfer of `id` to stop, and wake the driver so it notices.
    fn request_cancel(&self, id: EntityRef) {
        self.cancelled.lock().insert(id);
        self.cancel.notify_waiters();
    }

    /// Whether `id` has been cancelled and not yet cleared.
    fn is_cancelled(&self, id: EntityRef) -> bool {
        self.cancelled.lock().contains(&id)
    }

    /// Forget a cancellation, so the next request for `id` is not born
    /// cancelled.
    fn clear_cancel(&self, id: EntityRef) {
        self.cancelled.lock().remove(&id);
    }
}

impl Core {
    /// Fetch one attachment's bytes now, whatever its size, and wait for the
    /// answer.
    ///
    /// This is the route past `AUTO_FETCH_MAX_BYTES` that
    /// `docs/02-domain/attachments.md` §Lazy fetch's "Download" button needs.
    /// It returns when the chunks are on this device, when a client calls
    /// [`Core::cancel_attachment_fetch`], or when the relay has refused it
    /// `MAX_FETCH_ATTEMPTS` times — not on a timer, because the caller
    /// already has the better instrument: a Cancel button the user is looking
    /// at.
    ///
    /// Idempotent and cheap for an attachment already here: that case is a
    /// blob-store `exists` per chunk and no row, which is what makes this safe
    /// to call from a view that does not track what it has.
    ///
    /// # Errors
    ///
    /// [`AttachError::NotFound`] for an unknown or tombstoned id;
    /// [`AttachError::NotOnRelay`] for an attachment no device ever uploaded,
    /// which no amount of waiting will produce; [`AttachError::SyncOffline`]
    /// when no sync driver is running, since there is then nothing that could
    /// ever service the request; [`AttachError::FetchCancelled`] and
    /// [`AttachError::FetchUnavailable`] for the two ways a started transfer
    /// ends without bytes; [`AttachError::AbsentOnRelay`] where the relay has
    /// none, and [`AttachError::Erased`] where no device has them either.
    pub async fn fetch_attachment(&self, id: EntityRef) -> Result<(), AttachError> {
        self.ensure_open()?;
        self.ensure_writable()?;
        let att = self.attachment_row(id).await?;
        if self.attachment_is_local(&att)? {
            // Nothing to ask for. Clearing any stale row here rather than
            // leaving it is what stops a `partial` mark outliving the download
            // that succeeded after it.
            self.clear_blob_fetch(id)?;
            return Ok(());
        }
        if !att.is_fetchable() {
            return Err(AttachError::NotOnRelay { id });
        }
        if !self.sync_is_active() {
            return Err(AttachError::SyncOffline { id });
        }

        // Subscribe *before* the row is written. The driver can be mid-drain on
        // the poke from an unrelated submit, so a subscription taken afterwards
        // can miss the outcome of the very request being made.
        let mut outcomes = self.blob_fetch_signals().subscribe();
        self.blob_fetch_signals().clear_cancel(id);
        self.enqueue_blob_fetch(&att)?;
        tracing::info!(
            ev = "sync.blob.fetch_requested",
            attachment_h = hex_short(att.id.bytes()),
            blob_h = hex_short(&att.blob_id),
            n_bytes = att.size_bytes,
            "a client asked for an attachment's bytes, past the auto-fetch threshold"
        );
        // The same wake `attach_file` uses. `SessionEvent::Submit` already
        // drains blob transfers, so the request is acted on in this session
        // rather than at the next reconnect.
        self.poke_sync();

        loop {
            let event = tokio::select! {
                biased;
                // A vault closing under a pending download must not strand the
                // caller: the driver task is aborted on shutdown, so nothing
                // would ever publish the outcome this is waiting for.
                () = self.sync_shutdown_notified() => {
                    return Err(AttachError::from(CoreError::Closed))
                }
                r = outcomes.recv() => r,
            };
            match event {
                Ok(ev) if ev.attachment == id => {
                    return match ev.outcome {
                        AttachmentFetchOutcome::Fetched => Ok(()),
                        AttachmentFetchOutcome::Cancelled => {
                            Err(AttachError::FetchCancelled { id })
                        }
                        AttachmentFetchOutcome::Unavailable => Err(self.unavailable(&att)),
                        AttachmentFetchOutcome::Absent => Err(match self.unavailable(&att) {
                            AttachError::FetchUnavailable { id } => {
                                AttachError::AbsentOnRelay { id }
                            }
                            erased => erased,
                        }),
                    }
                }
                // Somebody else's attachment.
                Ok(_) => {}
                // A burst of outcomes overran this subscriber. The channel is
                // an optimisation, so fall back to the durable state, which is
                // authoritative either way.
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if self.attachment_is_local(&att)? {
                        return Ok(());
                    }
                    if self.attachment_fetch_state(id)? == AttachmentFetchState::Partial {
                        return Err(self.unavailable(&att));
                    }
                }
                // Only reachable if `Core` itself has gone, which it has not:
                // `self` owns the sender. Answered rather than asserted.
                Err(broadcast::error::RecvError::Closed) => {
                    return Err(AttachError::from(CoreError::Closed))
                }
            }
        }
    }

    /// Why the relay would not serve `att`: for a file restored after it was
    /// erased, that asking again will not help.
    fn unavailable(&self, att: &Attachment) -> AttachError {
        if self.blob_is_lost(&att.blob_id).unwrap_or(false) {
            AttachError::Erased { id: att.id }
        } else {
            AttachError::FetchUnavailable { id: att.id }
        }
    }

    /// Abort a running fetch of `id` and mark it `partial`.
    ///
    /// `docs/02-domain/attachments.md` §Lazy fetch: "The 'Cancel' button during
    /// transfer aborts and marks the attachment `partial: true` in cache."
    ///
    /// Synchronous, and does not wait for the driver to acknowledge. The
    /// button's job is to release the user, and a device with no reachable
    /// relay — the state a user is most likely to be cancelling *from* — has
    /// no driver activity to acknowledge anything. So the durable mark and the
    /// outcome are made here, and the driver's copy of the signal only decides
    /// how soon the socket stops reading.
    ///
    /// A no-op for an id with no request outstanding, including one whose
    /// transfer finished a moment ago: the `UPDATE` is conditioned on the row
    /// still being `requested`, so a cancel that loses that race does not
    /// contradict the `Fetched` outcome already published.
    ///
    /// # Errors
    ///
    /// Storage failures.
    pub fn cancel_attachment_fetch(&self, id: EntityRef) -> Result<(), AttachError> {
        self.ensure_open()?;
        // The flag first. A transfer already running in the driver is watching
        // it, and must be able to see it set the instant the wake arrives.
        self.blob_fetch_signals().request_cancel(id);
        if self.mark_blob_fetch_partial(id)? {
            self.blob_fetch_signals()
                .publish(id, AttachmentFetchOutcome::Cancelled);
        }
        Ok(())
    }

    /// This device's cache state for one attachment's bytes.
    ///
    /// What a client draws the placeholder from, beside
    /// [`Core::attachment_is_local`]: `Idle` with no local bytes is the
    /// "Download" state, `Requested` is the transfer with its Cancel button,
    /// and `Partial` is the interrupted transfer that re-tapping continues.
    ///
    /// # Errors
    ///
    /// Storage failures.
    pub fn attachment_fetch_state(
        &self,
        id: EntityRef,
    ) -> Result<AttachmentFetchState, AttachError> {
        self.ensure_open()?;
        let db = self.db();
        let state: Option<String> = db
            .conn()
            .query_row(
                "SELECT state FROM blob_fetches WHERE attachment_id = ?",
                rusqlite::params![&id.bytes()[..]],
                |r| r.get(0),
            )
            .map_or_else(
                |e| match e {
                    rusqlite::Error::QueryReturnedNoRows => Ok(None),
                    other => Err(other),
                },
                |v: String| Ok(Some(v)),
            )
            .map_err(CoreError::from)?;
        Ok(match state.as_deref() {
            Some(STATE_REQUESTED) => AttachmentFetchState::Requested,
            Some(STATE_PARTIAL) => AttachmentFetchState::Partial,
            _ => AttachmentFetchState::Idle,
        })
    }

    /// Record that `att`'s bytes have been asked for.
    ///
    /// Upsert rather than `INSERT OR IGNORE`, and that is the difference
    /// between a Cancel the user can undo and one they cannot: a cancelled
    /// request is left in the table as `partial`, so an insert that yielded to
    /// the existing row would make the second press of Download do nothing at
    /// all. Re-asking resets the state *and* the attempt count, because the
    /// count is a statement about one transfer and this is a new one.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn enqueue_blob_fetch(&self, att: &Attachment) -> Result<(), CoreError> {
        let now_ms = i64::try_from(self.now_ms()).unwrap_or(i64::MAX);
        let db = self.db();
        db.conn().execute(
            "INSERT INTO blob_fetches
             (attachment_id, blob_id, state, requested_at_ms, attempts, last_attempt_ms)
             VALUES (?, ?, ?, ?, 0, NULL)
             ON CONFLICT(attachment_id) DO UPDATE SET
                 state = excluded.state,
                 requested_at_ms = excluded.requested_at_ms,
                 attempts = 0,
                 last_attempt_ms = NULL",
            rusqlite::params![
                &att.id.bytes()[..],
                &att.blob_id[..],
                STATE_REQUESTED,
                now_ms,
            ],
        )?;
        Ok(())
    }

    /// The attachments a client has asked this device to fetch, oldest request
    /// first.
    ///
    /// **No size predicate.** The contrast with
    /// `crate::blob_sync::blobs_wanted`, which filters on
    /// `size_bytes <= AUTO_FETCH_MAX_BYTES`, is the entire point of this
    /// module: that threshold governs what this device fetches unasked, and a
    /// row here is a person asking.
    ///
    /// Oldest first because a user who pressed Download twice is waiting on the
    /// first answer, and bounded by [`MAX_FETCHES_PER_DRAIN`] for the reason
    /// the automatic queue is: the fetches run one after another, so this caps
    /// the work one drain does rather than any concurrency.
    ///
    /// A request that has failed is left out until its retry is due
    /// ([`fetch_retry_due`]), and the bound is applied after that filter, so
    /// requests waiting out a delay do not crowd a due one out of the drain.
    ///
    /// # Errors
    /// Storage or blob store failures.
    pub(crate) fn requested_blob_fetches(&self) -> Result<Vec<Attachment>, CoreError> {
        let now_ms = i64::try_from(self.now_ms()).unwrap_or(i64::MAX);
        let candidates: Vec<Attachment> = {
            let db = self.db();
            let mut stmt = db.conn().prepare(
                "SELECT attachment_id, attempts, last_attempt_ms FROM blob_fetches
                 WHERE state = ?
                 ORDER BY requested_at_ms ASC, attachment_id ASC
                 LIMIT ?",
            )?;
            let ids = stmt
                .query_map(rusqlite::params![STATE_REQUESTED, MAX_REQUEST_SCAN], |r| {
                    Ok((
                        r.get::<_, Vec<u8>>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let due = ids.into_iter().filter_map(|(raw, attempts, last)| {
                let attempts = u32::try_from(attempts).unwrap_or(u32::MAX);
                fetch_retry_due(attempts, last, now_ms).then_some(raw)
            });
            let mut rows = Vec::new();
            for raw in due.take(MAX_FETCHES_PER_DRAIN) {
                let mut id = [0u8; 16];
                let take = raw.len().min(16);
                id[..take].copy_from_slice(&raw[..take]);
                if let Some(a) = read_attachment(db.conn(), &id)? {
                    rows.push(a);
                }
            }
            rows
        };

        let store = self.blob_store().map_err(CoreError::from)?;
        let mut out = Vec::new();
        for att in candidates {
            if att.deleted || !att.is_fetchable() {
                continue;
            }
            if !store
                .has_all(&att.blob_id, att.chunk_count)
                .map_err(CoreError::from)?
            {
                out.push(att);
            }
        }
        Ok(out)
    }

    /// Whether any request is outstanding.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn fetches_requested(&self) -> Result<bool, CoreError> {
        Ok(self.db().conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM blob_fetches WHERE state = ?)",
            [STATE_REQUESTED],
            |r| r.get(0),
        )?)
    }

    /// Record one failed attempt at a requested fetch and return the new count.
    /// One that `moved` chunks here starts the count again: a file too large
    /// for one attempt on this link, or for one minute of the relay's budget,
    /// is on its way and not failing.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn note_blob_fetch_attempt(
        &self,
        id: EntityRef,
        moved: bool,
    ) -> Result<u32, CoreError> {
        let now_ms = i64::try_from(self.now_ms()).unwrap_or(i64::MAX);
        let db = self.db();
        db.conn().execute(
            "UPDATE blob_fetches
             SET attempts = CASE WHEN ? THEN 1 ELSE attempts + 1 END, last_attempt_ms = ?
             WHERE attachment_id = ?",
            rusqlite::params![moved, now_ms, &id.bytes()[..]],
        )?;
        let attempts: i64 = db
            .conn()
            .query_row(
                "SELECT attempts FROM blob_fetches WHERE attachment_id = ?",
                rusqlite::params![&id.bytes()[..]],
                |r| r.get(0),
            )
            .unwrap_or(0);
        Ok(u32::try_from(attempts).unwrap_or(u32::MAX))
    }

    /// Mark a running request `partial`, and report whether it was still
    /// running.
    ///
    /// `false` means the row had already left the `requested` state — finished,
    /// or cancelled a moment ago — and is what keeps a losing cancel from
    /// contradicting an outcome already published.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn mark_blob_fetch_partial(&self, id: EntityRef) -> Result<bool, CoreError> {
        let db = self.db();
        let changed = db.conn().execute(
            "UPDATE blob_fetches SET state = ? WHERE attachment_id = ? AND state = ?",
            rusqlite::params![STATE_PARTIAL, &id.bytes()[..], STATE_REQUESTED],
        )?;
        Ok(changed > 0)
    }

    /// Forget a request. Called when the chunks are here, and when the
    /// attachment they name is not.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn clear_blob_fetch(&self, id: EntityRef) -> Result<(), CoreError> {
        let db = self.db();
        db.conn().execute(
            "DELETE FROM blob_fetches WHERE attachment_id = ?",
            rusqlite::params![&id.bytes()[..]],
        )?;
        Ok(())
    }
}

/// Pull the ciphertext for attachments a client has asked for, ignoring the
/// auto-fetch threshold.
///
/// Run by [`crate::blob_sync::drain`] before its automatic fetch drain, because
/// somebody is watching this one and nobody is watching that one. `Err(())`
/// means this transport has no blob API, which is the caller's signal to stop
/// rather than try the automatic half against it too.
///
/// It lives here rather than beside its sibling in `blob_sync` because
/// [`or_cancelled`] is the subject of this module and the two are one
/// mechanism read in one place.
pub(crate) async fn drain_requested<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
) -> Result<(), ()> {
    let Ok(wanted) = core.requested_blob_fetches() else {
        return Ok(());
    };
    for att in wanted {
        // Everything but `Unsupported` has already been counted against the
        // request and logged inside; the next drain tries again.
        if matches!(
            fetch_one(core, transport, &att).await,
            Err(TransportError::Unsupported)
        ) {
            return Err(());
        }
    }
    Ok(())
}

/// One requested attachment, all the way to a stored blob or a parked request.
async fn fetch_one<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    att: &Attachment,
) -> Result<(), TransportError> {
    let signals = core.blob_fetch_signals();
    // A cancel that arrived before the driver reached this row. Checked here as
    // well as inside the select because the select's own check races only the
    // transfer, not the queue.
    if signals.is_cancelled(att.id) {
        note_cancelled(core, att);
        return Ok(());
    }
    let blob = BlobRef::original(att);
    let store = match core.blob_store() {
        Ok(store) => store,
        Err(e) => {
            count_failure(core, att, false, "not_stored", Some(&e.to_string()));
            return Ok(());
        }
    };
    let held_before = store.held_chunks(&att.blob_id).map_or(0, |held| held.len());
    let _ = core.note_blob_arriving(&blob);
    let fetched = {
        let progress = Transferring::start(
            core,
            att.blob_id,
            Some(att.id),
            att.size_bytes,
            TransferDirection::Download,
        );
        let transfer = download(transport, &store, &blob, None, |chunks| {
            progress.at(chunks);
        });
        or_cancelled(signals, att.id, transfer).await
    };
    let moved = store
        .held_chunks(&att.blob_id)
        .is_ok_and(|held| held.len() > held_before);
    if !matches!(fetched, Some(Ok(Downloaded::Complete))) {
        let _ = core.note_blob_not_arrived(&blob);
    }
    match fetched {
        None => note_cancelled(core, att),
        Some(Ok(Downloaded::Complete)) => {
            if let Err(e) = core.note_blob_cached(&blob) {
                count_failure(core, att, moved, "not_stored", Some(&e.to_string()));
                return Ok(());
            }
            let _ = core.clear_lost_blob(&att.blob_id);
            let _ = core.clear_blob_fetch(att.id);
            signals.clear_cancel(att.id);
            signals.publish(att.id, AttachmentFetchOutcome::Fetched);
            tracing::info!(
                ev = "sync.blob.fetched",
                attachment_h = hex_short(att.id.bytes()),
                blob_h = hex_short(&att.blob_id),
                n_bytes = att.size_bytes,
                "an attachment a client asked for is now readable here"
            );
        }
        // Not committed yet, or not this account's. Ordinary rather than
        // wrong — the commonest instance is a device still uploading — so it
        // counts an attempt and waits for the next drain.
        Some(Ok(Downloaded::Absent)) => count_failure(core, att, moved, NOT_ON_RELAY, None),
        Some(Ok(Downloaded::Rejected)) => count_failure(core, att, moved, "rejected", None),
        Some(Err(DownloadError::Transport(TransportError::Unsupported))) => {
            return Err(TransportError::Unsupported)
        }
        Some(Err(DownloadError::Transport(e))) => {
            count_failure(core, att, moved, "transport", Some(&e.to_string()));
        }
        Some(Err(DownloadError::Store(e))) => {
            count_failure(core, att, moved, "not_stored", Some(&e.to_string()));
        }
    }
    Ok(())
}

/// `transfer`, or `None` if the attachment is cancelled first.
///
/// The loop exists because [`Notify`] is edge-triggered and the set is the
/// truth: a wake means *somebody* was cancelled, so this re-reads whether it
/// was this one and goes back to waiting if not. Arming the notification before
/// reading the set is what closes the lost-wakeup window — a cancel landing
/// between the read and the arm would otherwise wake nobody, and the user would
/// watch a Cancel button do nothing until the download finished on its own.
async fn or_cancelled<F: Future>(
    signals: &BlobFetchSignals,
    id: EntityRef,
    transfer: F,
) -> Option<F::Output> {
    tokio::pin!(transfer);
    loop {
        let wake = signals.cancel.notified();
        tokio::pin!(wake);
        wake.as_mut().enable();
        if signals.is_cancelled(id) {
            return None;
        }
        tokio::select! {
            biased;
            () = &mut wake => {}
            r = &mut transfer => return Some(r),
        }
    }
}

/// Settle a cancelled transfer: park the row and clear the signal.
///
/// Publishes nothing. [`Core::cancel_attachment_fetch`] already did, at the
/// moment the user pressed the button, which is the moment they should have
/// been released — this is the driver catching up with a decision already
/// taken.
fn note_cancelled(core: &Core, att: &Attachment) {
    let _ = core.mark_blob_fetch_partial(att.id);
    core.blob_fetch_signals().clear_cancel(att.id);
    tracing::info!(
        ev = "sync.blob.fetch_cancelled",
        attachment_h = hex_short(att.id.bytes()),
        blob_h = hex_short(&att.blob_id),
        "a client cancelled an attachment download; asking again goes on from the chunks that arrived"
    );
}

/// The `reason` of an attempt the relay answered with "no such blob".
const NOT_ON_RELAY: &str = "not_on_relay";

/// Count one failed attempt, and park the request if that was the last one.
fn count_failure(
    core: &Core,
    att: &Attachment,
    moved: bool,
    reason: &'static str,
    cause: Option<&str>,
) {
    let attempts = core
        .note_blob_fetch_attempt(att.id, moved)
        .unwrap_or(u32::MAX);
    // No later attempt finds a file that was erased everywhere.
    let gone = reason == NOT_ON_RELAY && core.blob_is_lost(&att.blob_id).unwrap_or(false);
    if gone || attempts >= MAX_FETCH_ATTEMPTS {
        park(core, att, reason);
        return;
    }
    tracing::warn!(
        ev = "sync.blob.fetch_failed",
        err_code = "SYNC_NETWORK_UNAVAILABLE",
        err_kind = "transient",
        retryable = true,
        attachment_h = hex_short(att.id.bytes()),
        blob_h = hex_short(&att.blob_id),
        attempt = attempts,
        reason = reason,
        cause = cause.unwrap_or("-"),
        "a requested attachment's bytes have not arrived; the request stands"
    );
}

/// Park a request as `partial` and tell whoever is waiting.
fn park(core: &Core, att: &Attachment, reason: &'static str) {
    if core.mark_blob_fetch_partial(att.id).unwrap_or(false) {
        let outcome = if reason == NOT_ON_RELAY {
            AttachmentFetchOutcome::Absent
        } else {
            AttachmentFetchOutcome::Unavailable
        };
        core.blob_fetch_signals().publish(att.id, outcome);
    }
    core.blob_fetch_signals().clear_cancel(att.id);
    tracing::warn!(
        ev = "sync.blob.fetch_abandoned",
        err_code = "SYNC_NETWORK_UNAVAILABLE",
        err_kind = "transient",
        retryable = true,
        attachment_h = hex_short(att.id.bytes()),
        blob_h = hex_short(&att.blob_id),
        reason = reason,
        "a requested attachment download is out of attempts; it is marked partial"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blob_sync::AUTO_FETCH_MAX_BYTES;
    use crate::config::CoreConfig;
    use crate::test_support::{a_file_of, a_task, lose_chunks, open_vault, BlobRelay};
    use crate::unlock::Unlock;
    use std::sync::Arc;
    use sunrise_crypto::keys::VaultRootKey;

    /// Attach `bytes` and then take the chunks away, which is exactly the state
    /// a replica that received the metadata op and not the ciphertext is in.
    async fn a_remote_attachment(core: &Core, bytes: &[u8]) -> sunrise_domain::Attachment {
        let task = a_task(core).await;
        let att = core
            .attach_file(task, "lease.pdf".into(), "application/pdf".into(), bytes)
            .await
            .expect("attach");
        lose_chunks(core);
        att
    }

    /// The defect issue #227 reports, stated as the difference between the two
    /// queues: the automatic one will not look at an attachment over the
    /// threshold, and the requested one does not care what size it is.
    ///
    /// Over the threshold by one byte rather than by a comfortable margin,
    /// because the boundary is the thing being asserted.
    #[tokio::test]
    async fn a_requested_fetch_ignores_the_auto_fetch_threshold() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let big = vec![7u8; usize::try_from(AUTO_FETCH_MAX_BYTES).unwrap() + 1];
        let att = a_remote_attachment(&core, &big).await;

        assert!(
            crate::blob_sync::awaiting_bytes(&core).is_empty(),
            "an attachment over the threshold is never fetched unasked — that is the \
             threshold working, and before #227 it was also the end of the road"
        );
        assert!(
            core.requested_blob_fetches().expect("scan").is_empty(),
            "nobody has asked for it yet"
        );

        core.enqueue_blob_fetch(&att).expect("request");
        let wanted = core.requested_blob_fetches().expect("scan");
        assert_eq!(wanted.len(), 1);
        assert_eq!(wanted[0].id, att.id);
        assert!(
            wanted[0].size_bytes > AUTO_FETCH_MAX_BYTES,
            "the queue the driver reads must be able to name a blob the threshold refused"
        );
    }

    /// The document's sentence: "The 'Cancel' button during transfer aborts and
    /// marks the attachment `partial: true` in cache."
    #[tokio::test]
    async fn cancelling_marks_the_request_partial_and_stops_the_driver_seeing_it() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let att = a_remote_attachment(&core, b"%PDF-1.7 a lease").await;

        assert_eq!(
            core.attachment_fetch_state(att.id).expect("state"),
            AttachmentFetchState::Idle,
            "an attachment nobody has asked for is not partial, it is untouched"
        );

        core.enqueue_blob_fetch(&att).expect("request");
        assert_eq!(
            core.attachment_fetch_state(att.id).expect("state"),
            AttachmentFetchState::Requested
        );

        core.cancel_attachment_fetch(att.id).expect("cancel");
        assert_eq!(
            core.attachment_fetch_state(att.id).expect("state"),
            AttachmentFetchState::Partial
        );
        assert!(
            core.requested_blob_fetches().expect("scan").is_empty(),
            "a cancelled request must stop being work the driver picks up"
        );
    }

    /// Asking again for a `partial` attachment is a new request.
    ///
    /// The row is left behind on cancel rather than deleted — that is what
    /// makes the state visible — so the second press has to be able to move it
    /// back. An insert that yielded to the existing row would make Download do
    /// nothing at all the second time, which is the one failure a user cannot
    /// distinguish from the feature not existing.
    #[tokio::test]
    async fn a_cancelled_fetch_can_be_asked_for_again() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let att = a_remote_attachment(&core, b"%PDF-1.7 a lease").await;

        core.enqueue_blob_fetch(&att).expect("request");
        core.note_blob_fetch_attempt(att.id, false)
            .expect("one refusal");
        core.cancel_attachment_fetch(att.id).expect("cancel");

        core.enqueue_blob_fetch(&att).expect("ask again");
        assert_eq!(
            core.attachment_fetch_state(att.id).expect("state"),
            AttachmentFetchState::Requested
        );
        let wanted = core.requested_blob_fetches().expect("scan");
        assert_eq!(wanted.len(), 1, "the second press must reach the driver");
        assert_eq!(wanted[0].id, att.id);

        let attempts: i64 = core
            .db()
            .conn()
            .query_row(
                "SELECT attempts FROM blob_fetches WHERE attachment_id = ?",
                rusqlite::params![&att.id.bytes()[..]],
                |r| r.get(0),
            )
            .expect("read the row");
        assert_eq!(
            attempts, 0,
            "the attempt count describes one transfer, and this is a new one"
        );
    }

    /// A cancelled transfer keeps the chunks that arrived, and asking again
    /// goes on from them.
    #[tokio::test]
    async fn a_cancelled_transfer_resumes_from_the_chunks_that_arrived() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let bytes = a_file_of(4);
        let task = a_task(&core).await;
        let att = core
            .attach_file(task, "lease.pdf".into(), "application/pdf".into(), &bytes)
            .await
            .expect("attach");
        let mut relay = BlobRelay::holding(&core, &BlobRef::original(&att));
        lose_chunks(&core);

        core.enqueue_blob_fetch(&att).expect("request");
        let pressing = core.clone();
        relay.refuse_get = Some(Box::new(move |idx| {
            // The button, pressed while the third chunk is on its way.
            if idx == 2 {
                pressing.cancel_attachment_fetch(att.id).expect("cancel");
                return Some(crate::test_support::dropped());
            }
            None
        }));
        drain_requested(&core, &mut relay).await.expect("drain");
        assert_eq!(
            core.attachment_fetch_state(att.id).expect("state"),
            AttachmentFetchState::Partial
        );
        assert!(core.attachment_transfers().is_empty());

        relay.refuse_get = None;
        relay.gets.clear();
        // What `fetch_attachment` does with a request made again.
        core.blob_fetch_signals().clear_cancel(att.id);
        core.enqueue_blob_fetch(&att).expect("ask again");
        drain_requested(&core, &mut relay).await.expect("drain");
        assert_eq!(relay.gets, [2, 3], "the first two are here already");
        assert_eq!(core.attachment_bytes(att.id).await.expect("read"), bytes);
    }

    /// A file bigger than the relay lets this account read at once arrives in
    /// as many attempts as it takes: one that brought a chunk is not one of
    /// the ten a request gets.
    #[tokio::test]
    async fn a_download_that_gets_one_chunk_an_attempt_is_not_given_up() {
        let dir = tempfile::tempdir().unwrap();
        let (core, clock) = crate::test_support::open_stepped(dir.path()).await;
        let bytes = a_file_of(usize::try_from(MAX_FETCH_ATTEMPTS).unwrap() + 3);
        let task = a_task(&core).await;
        let att = core
            .attach_file(task, "lease.pdf".into(), "application/pdf".into(), &bytes)
            .await
            .expect("attach");
        let mut relay = BlobRelay::holding(&core, &BlobRef::original(&att));
        lose_chunks(&core);
        let mut allowed = true;
        relay.refuse_get = Some(Box::new(move |_| {
            allowed = !allowed;
            allowed.then(crate::test_support::dropped)
        }));

        core.enqueue_blob_fetch(&att).expect("request");
        for _ in 0..att.chunk_count {
            drain_requested(&core, &mut relay).await.expect("drain");
            clock.advance(60_000);
        }
        assert_eq!(core.attachment_bytes(att.id).await.expect("read"), bytes);
    }

    /// The cancel that loses its race.
    ///
    /// A transfer that finished a microsecond before the button was pressed has
    /// already published `Fetched` and deleted its row. Marking it `partial`
    /// then would contradict an answer the client already has — and would
    /// leave a permanent `partial` badge on an attachment that opens.
    #[tokio::test]
    async fn a_cancel_that_arrives_after_the_bytes_did_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let att = a_remote_attachment(&core, b"%PDF-1.7 a lease").await;

        core.enqueue_blob_fetch(&att).expect("request");
        core.clear_blob_fetch(att.id)
            .expect("the transfer finished");

        assert!(
            !core.mark_blob_fetch_partial(att.id).expect("mark"),
            "there is no running request to cancel"
        );
        core.cancel_attachment_fetch(att.id).expect("cancel");
        assert_eq!(
            core.attachment_fetch_state(att.id).expect("state"),
            AttachmentFetchState::Idle
        );
    }

    /// An attachment whose bytes are already here needs no relay, no driver and
    /// no row — which is what makes this safe to call from a view that does not
    /// track what it holds. It also clears a stale `partial` mark, so a
    /// cancelled download that later arrived by the automatic queue stops
    /// advertising itself as interrupted.
    #[tokio::test]
    async fn fetching_an_attachment_that_is_already_here_is_a_no_op() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let task = a_task(&core).await;
        let att = core
            .attach_file(task, "lease.pdf".into(), "application/pdf".into(), b"here")
            .await
            .expect("attach");

        core.enqueue_blob_fetch(&att).expect("request");
        core.cancel_attachment_fetch(att.id).expect("cancel");
        assert_eq!(
            core.attachment_fetch_state(att.id).expect("state"),
            AttachmentFetchState::Partial
        );

        core.fetch_attachment(att.id).await.expect("already here");
        assert_eq!(
            core.attachment_fetch_state(att.id).expect("state"),
            AttachmentFetchState::Idle,
            "a `partial` mark must not outlive the bytes arriving"
        );
    }

    /// A vault with no sync session is answered rather than left waiting.
    ///
    /// The CLI opens exactly this vault for every subcommand but `sync`, and a
    /// Download that hung there would be indistinguishable from a slow relay.
    #[tokio::test]
    async fn fetching_without_a_sync_session_is_refused_rather_than_awaited() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let att = a_remote_attachment(&core, b"%PDF-1.7 a lease").await;

        assert!(matches!(
            core.fetch_attachment(att.id).await,
            Err(AttachError::SyncOffline { .. })
        ));
        assert_eq!(
            core.attachment_fetch_state(att.id).expect("state"),
            AttachmentFetchState::Idle,
            "a refused request must not leave a row claiming one is outstanding"
        );
    }

    /// A clock a test moves by hand.
    #[derive(Debug)]
    struct HandClock(parking_lot::Mutex<u64>);
    impl crate::config::Clock for HandClock {
        fn now_ms(&self) -> u64 {
            *self.0.lock()
        }
    }

    /// A relay that holds no blob yet: every fetch answers `404`, which is
    /// what an attachment whose uploader has not finished looks like.
    struct NotYetUploaded {
        asked: u32,
    }

    #[async_trait::async_trait]
    impl Transport for NotYetUploaded {
        async fn send_frame(&mut self, _frame: Vec<u8>) -> Result<(), TransportError> {
            Ok(())
        }
        async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
            Ok(None)
        }
        async fn close(&mut self) -> Result<(), TransportError> {
            Ok(())
        }
        async fn blob_fetch_chunk(
            &mut self,
            _blob_id: &[u8; 16],
            _chunk_idx: u32,
            _grant: Option<&[u8; 16]>,
        ) -> Result<sunrise_sync::BlobChunk, TransportError> {
            self.asked += 1;
            Ok(sunrise_sync::BlobChunk::Absent)
        }
    }

    fn attempts_of(core: &Core, id: EntityRef) -> i64 {
        core.db()
            .conn()
            .query_row(
                "SELECT attempts FROM blob_fetches WHERE attachment_id = ?",
                rusqlite::params![&id.bytes()[..]],
                |r| r.get(0),
            )
            .expect("read the row")
    }

    /// A burst of drains cannot spend a request's attempts.
    ///
    /// The driver drains on every inbound batch, every submit and every resync
    /// tick, and a busy session runs several inside one second. Counted per
    /// drain, a Download pressed while the other device was still uploading
    /// ran out of attempts — `Unavailable`, shown to the person who pressed it
    /// — before the upload it was waiting for could finish. The e2e
    /// `an_attachment_over_the_auto_fetch_threshold_arrives_when_it_is_asked_for`
    /// failed exactly so, ten `404`s inside 550 ms. Here the burst happens at
    /// one instant of a hand-moved clock, so the schedule is the only variable.
    #[tokio::test]
    async fn a_burst_of_drains_spends_one_attempt_not_all_of_them() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(HandClock(parking_lot::Mutex::new(1_700_000_000_000)));
        let cfg = CoreConfig::with_clock(
            dir.path().to_path_buf(),
            "0.1.0+test",
            clock.clone(),
            Arc::new(crate::config::SystemRng),
        );
        let core = Core::open(
            cfg,
            Unlock::DevicePaired {
                root: VaultRootKey::from_bytes([7u8; 32]),
                paired: None,
            },
        )
        .await
        .expect("open");
        let att = a_remote_attachment(&core, b"%PDF-1.7 a lease").await;
        core.enqueue_blob_fetch(&att).expect("request");

        let mut relay = NotYetUploaded { asked: 0 };
        for _ in 0..MAX_FETCH_ATTEMPTS * 2 {
            drain_requested(&core, &mut relay).await.expect("drain");
        }
        assert_eq!(relay.asked, 1, "one attempt, then the request waits");
        assert_eq!(attempts_of(&core, att.id), 1);
        assert_eq!(
            core.attachment_fetch_state(att.id).expect("state"),
            AttachmentFetchState::Requested,
            "the request still stands"
        );

        // Each later attempt waits out its own delay, and only then.
        for n in 1..MAX_FETCH_ATTEMPTS {
            let wait = fetch_retry_delay_ms(n);
            *clock.0.lock() += wait - 1;
            drain_requested(&core, &mut relay).await.expect("drain");
            assert_eq!(relay.asked, n, "not due one millisecond early");
            *clock.0.lock() += 1;
            drain_requested(&core, &mut relay).await.expect("drain");
            assert_eq!(relay.asked, n + 1, "due once the delay is out");
        }
        assert_eq!(
            core.attachment_fetch_state(att.id).expect("state"),
            AttachmentFetchState::Partial,
            "a blob the relay never gets is still given up on"
        );
    }

    /// The schedule the bound is made of: nothing before the first failure,
    /// doubling after, capped, and long enough in total to wait out an upload.
    #[test]
    fn the_retry_delay_doubles_to_its_cap() {
        assert_eq!(fetch_retry_delay_ms(0), 0);
        assert_eq!(fetch_retry_delay_ms(1), FETCH_RETRY_BASE_DELAY_MS);
        assert_eq!(fetch_retry_delay_ms(2), FETCH_RETRY_BASE_DELAY_MS * 2);
        assert_eq!(fetch_retry_delay_ms(7), FETCH_RETRY_MAX_DELAY_MS);
        assert_eq!(fetch_retry_delay_ms(u32::MAX), FETCH_RETRY_MAX_DELAY_MS);
        let span: u64 = (1..MAX_FETCH_ATTEMPTS).map(fetch_retry_delay_ms).sum();
        assert_eq!(
            span, 121_500,
            "about two minutes from first refusal to parked"
        );

        assert!(fetch_retry_due(0, None, 0), "never tried");
        assert!(!fetch_retry_due(1, Some(1_000), 1_499));
        assert!(fetch_retry_due(1, Some(1_000), 1_500));
        assert!(
            fetch_retry_due(3, Some(10_000), 9_000),
            "a clock that went backwards does not strand the request"
        );
    }

    /// An attachment written before `ciphertext_hash` existed cannot be named
    /// on the relay, so Download is a button that would never work and says so.
    #[tokio::test]
    async fn an_attachment_that_was_never_uploaded_cannot_be_fetched() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let att = a_remote_attachment(&core, b"%PDF-1.7 a lease").await;
        core.db()
            .conn()
            .execute(
                "UPDATE attachments SET ciphertext_hash = X'' WHERE id = ?",
                rusqlite::params![&att.id.bytes()[..]],
            )
            .expect("blank the hash, as a pre-0024 row reads back");

        assert!(matches!(
            core.fetch_attachment(att.id).await,
            Err(AttachError::NotOnRelay { .. })
        ));
    }

    // ---- how a started fetch ends (issue #604) ----------------------------

    /// Mark sync active with a driver that never connects, so
    /// [`Core::fetch_attachment`] gets past `SyncOffline` and every outcome it
    /// sees is one this test publishes.
    fn start_a_driver_that_never_connects(core: &Arc<Core>) {
        let factory: crate::sync_driver::TransportFactory =
            Arc::new(|_| Box::pin(std::future::pending()));
        core.start_sync(factory).expect("start");
    }

    /// Spawn `fetch_attachment(id)` and return once it has subscribed and
    /// written its request row, which it does in that order.
    async fn a_waiting_fetch(
        core: &Arc<Core>,
        id: EntityRef,
    ) -> tokio::task::JoinHandle<Result<(), AttachError>> {
        let waiting = Arc::clone(core);
        let handle = tokio::spawn(async move { waiting.fetch_attachment(id).await });
        for _ in 0..10_000 {
            if core.attachment_fetch_state(id).expect("state") == AttachmentFetchState::Requested {
                return handle;
            }
            tokio::task::yield_now().await;
        }
        panic!("the fetch never wrote its request row");
    }

    /// Publish more outcomes than [`OUTCOME_BUFFER`] holds, all for another
    /// attachment, so the waiting subscriber's next receive is `Lagged`.
    fn overrun_the_outcome_channel(core: &Core) {
        let stranger = EntityRef::new(sunrise_id::EntityKind::Task, [0xab; 16]);
        for _ in 0..=OUTCOME_BUFFER {
            core.blob_fetch_signals()
                .publish(stranger, AttachmentFetchOutcome::Fetched);
        }
    }

    /// A request the driver gives up on ends the waiting call with
    /// `FetchUnavailable`, which is what tells the client to show the
    /// interrupted state rather than keep a spinner running. Where the relay has
    /// no such file, it says that.
    #[tokio::test]
    async fn a_request_the_driver_parks_ends_the_wait_as_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let att = a_remote_attachment(&core, b"%PDF-1.7 a lease").await;
        start_a_driver_that_never_connects(&core);

        for reason in ["test", NOT_ON_RELAY] {
            let fetch = a_waiting_fetch(&core, att.id).await;
            park(&core, &att, reason);
            let answer = fetch.await.expect("join");
            let absent = matches!(answer, Err(AttachError::AbsentOnRelay { id }) if id == att.id);
            let unavailable =
                matches!(answer, Err(AttachError::FetchUnavailable { id }) if id == att.id);
            let as_said = (absent, unavailable) == (reason == NOT_ON_RELAY, reason == "test");
            assert!(as_said, "{reason}: got {answer:?}");
        }
        assert_eq!(
            core.attachment_fetch_state(att.id).expect("state"),
            AttachmentFetchState::Partial
        );
    }

    /// A subscriber the channel overran falls back to the durable row: a
    /// request parked while it lagged ends as `FetchUnavailable`, though the
    /// `Unavailable` outcome itself was never published to it.
    #[tokio::test]
    async fn a_lagged_wait_reads_a_parked_request_as_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let att = a_remote_attachment(&core, b"%PDF-1.7 a lease").await;
        start_a_driver_that_never_connects(&core);

        let fetch = a_waiting_fetch(&core, att.id).await;
        overrun_the_outcome_channel(&core);
        assert!(core.mark_blob_fetch_partial(att.id).expect("mark"));

        let answer = fetch.await.expect("join");
        assert!(
            matches!(answer, Err(AttachError::FetchUnavailable { id }) if id == att.id),
            "got {answer:?}"
        );
    }

    /// A Download of a file that was restored after everyone had erased it is
    /// answered by the first attempt, and the answer says why.
    #[tokio::test]
    async fn a_download_of_an_erased_file_says_so_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let att = a_remote_attachment(&core, b"%PDF-1.7 a lease").await;
        core.db()
            .conn()
            .execute(
                "INSERT INTO blob_removals (blob_id, attachment_id, removed_at_ms, lost_at_ms)
                 VALUES (?, ?, 0, 1)",
                rusqlite::params![&att.blob_id[..], &att.id.bytes()[..]],
            )
            .unwrap();
        start_a_driver_that_never_connects(&core);
        let fetch = a_waiting_fetch(&core, att.id).await;
        let mut relay = BlobRelay::default();
        drain_requested(&core, &mut relay).await.expect("drain");
        assert_eq!(relay.gets.len(), 1);
        let answer = fetch.await.expect("join");
        assert!(
            matches!(answer, Err(AttachError::Erased { id }) if id == att.id),
            "got {answer:?}"
        );
    }

    /// The other half of the fallback: bytes that arrived while the
    /// subscriber lagged end the wait with success, and a lag with the request
    /// still outstanding keeps waiting until an outcome for it arrives.
    #[tokio::test]
    async fn a_lagged_wait_reads_arrived_bytes_as_fetched_and_otherwise_keeps_waiting() {
        let dir = tempfile::tempdir().unwrap();
        let core = open_vault(dir.path()).await;
        let task = a_task(&core).await;
        let att = core
            .attach_file(task, "lease.pdf".into(), "application/pdf".into(), b"here")
            .await
            .expect("attach");
        let blobs = dir.path().join("blobs");
        let kept = dir.path().join("blobs.kept");
        std::fs::rename(&blobs, &kept).expect("take the chunks away");
        start_a_driver_that_never_connects(&core);

        // Lagged, with the request still outstanding: the call keeps waiting.
        let fetch = a_waiting_fetch(&core, att.id).await;
        overrun_the_outcome_channel(&core);
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        assert!(!fetch.is_finished(), "a lag alone is not an answer");

        // Lagged again, and the bytes are here by then.
        std::fs::rename(&kept, &blobs).expect("the chunks arrive");
        overrun_the_outcome_channel(&core);
        fetch
            .await
            .expect("join")
            .expect("bytes found on the fallback read are a fetch");
    }
}
