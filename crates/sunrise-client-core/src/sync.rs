//! Driving the sync engine from a client: the transport factory every client
//! dials with, the bounded "bring this vault level once" a backgrounded app
//! runs, and the wait for a replay or an outbox to catch up.
//!
//! `docs/07-clients/mobile-ios.md` §Background sync and §Push handling. iOS
//! hands an app a short, OS-chosen budget and suspends it again when the app
//! reports done or the budget ends. The long-lived driver
//! [`sunrise_core::Core::start_sync`] starts is the wrong shape for that on its
//! own: it never reports "done", and a session it holds from before the app was
//! suspended can look live while the socket under it is long dead.
//! [`sync_once`] is the bounded shape.
//!
//! # One driver, not two
//!
//! [`sync_once`] does not run a second sync engine beside the driver. It
//! starts the driver if nothing has, makes the driver open a **fresh**
//! session, and waits until that session reports what `sunrise sync --once`
//! waits for: `Live` with nothing left in the outbox. Two engines would race
//! over the same outbox and cursors; one driver has one of each.
//!
//! "Fresh" is what [`SyncLink`] is for. Every transport the driver dials is
//! wrapped so that a kick ends the session the wrapper belongs to, and every
//! dial is counted. [`sync_once`] reads the count, kicks, and accepts `Live`
//! only from a session dialled after the read — so a session that was `Live`
//! before the app was suspended cannot answer for one that has caught up now.
//!
//! # Expiry
//!
//! When the OS ends the budget, the client cancels the [`SyncCancel`] it
//! passed in, and [`sync_once`] returns at once with `completed == false`. A
//! caller that drops the future instead gets the same result.
//!
//! Nothing here holds a transaction: the wait only reads status, and the
//! driver applies each inbound op through `Core::apply_remote_all`, which
//! commits it whole or not at all while the database lock is held, never
//! across an await. Dropping the wait therefore leaves no half-applied batch,
//! and the next run picks up from the cursors the committed ops advanced — at
//! worst replaying an op the relay sent twice, which the op log absorbs as a
//! duplicate.
//!
//! # Time
//!
//! Every deadline here is either the core's injected clock
//! ([`Core::now_ms`]) or a tokio timer; nothing reads the host's clock.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use sunrise_core::{
    BoxTransport, ConnectFuture, Core, CoreError, CredentialRead, Query, QueryResult, SyncStatus,
    TransportFactory,
};
use sunrise_sync::{
    BlobChunk, BlobCommit, BlobRemoval, BlobRestored, DeviceSigner, ReinstateOutcome, RemovedBlob,
    RevokeOutcome, SseTransport, SyncState, Transport, TransportError,
};
use tokio::sync::broadcast::error::TryRecvError;
use tokio::sync::watch;

/// How often a wait re-reads the status when no update arrives. The status
/// broadcast is what normally wakes [`sync_once`]; this is the floor for the
/// one transition the broadcast does not carry — the outbox count, which
/// `Core::query` reads from the database.
pub const STATUS_POLL: Duration = Duration::from_millis(200);

/// The kick and the dial count every transport the driver dials shares.
///
/// Built once per open vault and cloned into each transport factory, so a
/// driver started on launch and the [`sync_once`] a background task runs later
/// see the same count and answer the same kick.
#[derive(Clone)]
pub struct SyncLink {
    /// Bumped to end every session dialled before the bump.
    kick: Arc<watch::Sender<u64>>,
    /// Transports dialled since the vault opened.
    dialled: Arc<AtomicU64>,
}

impl Default for SyncLink {
    fn default() -> Self {
        Self::new()
    }
}

impl SyncLink {
    /// A link nothing has dialled through.
    #[must_use]
    pub fn new() -> Self {
        Self {
            kick: Arc::new(watch::Sender::new(0)),
            dialled: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Wrap one freshly dialled transport, and count it.
    #[must_use]
    pub fn wrap(&self, inner: BoxTransport) -> BoxTransport {
        self.dialled.fetch_add(1, Ordering::SeqCst);
        let kick = self.kick.subscribe();
        let born = *kick.borrow();
        Box::new(KickableTransport { inner, kick, born })
    }

    /// Transports dialled through this link so far.
    #[must_use]
    pub fn dialled(&self) -> u64 {
        self.dialled.load(Ordering::SeqCst)
    }

    /// End every session dialled before now. The next dial is unaffected.
    pub fn kick(&self) {
        self.kick
            .send_modify(|epoch| *epoch = epoch.wrapping_add(1));
    }
}

impl std::fmt::Debug for SyncLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncLink")
            .field("epoch", &*self.kick.borrow())
            .field("dialled", &self.dialled())
            .finish()
    }
}

/// A transport that reports its stream ended once it is kicked.
///
/// "Ended" is `Ok(None)`, the same answer a relay that closed the stream
/// gives, so the driver reacts the way it reacts to any dropped link: tear the
/// session down and dial again on its first backoff step. Nothing about the
/// driver changes for this to work, which is the point — the kick rides a path
/// every disconnection already exercises.
///
/// Every other [`Transport`] method forwards to `inner`. One left to the
/// trait's default would answer [`TransportError::Unsupported`] on every
/// client that dials through a [`SyncLink`], whatever `inner` supports, so the
/// tests hold this impl to the trait's whole method list.
struct KickableTransport {
    inner: BoxTransport,
    kick: watch::Receiver<u64>,
    /// The epoch when this transport was dialled. A kick is any epoch past it.
    born: u64,
}

#[async_trait::async_trait]
impl Transport for KickableTransport {
    async fn send_frame(&mut self, frame: Vec<u8>) -> Result<(), TransportError> {
        self.inner.send_frame(frame).await
    }

    async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        let Self { inner, kick, born } = self;
        let born = *born;
        let kicked = async {
            // A sender that is gone can never kick, so a closed channel waits
            // forever rather than ending the session.
            if kick.wait_for(|epoch| *epoch != born).await.is_err() {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            biased;
            () = kicked => Ok(None),
            frame = inner.recv_frame() => frame,
        }
    }

    async fn close(&mut self) -> Result<(), TransportError> {
        self.inner.close().await
    }

    async fn revoke_device(
        &mut self,
        device_id: [u8; 16],
    ) -> Result<RevokeOutcome, TransportError> {
        self.inner.revoke_device(device_id).await
    }

    async fn reinstate_device(
        &mut self,
        device_id: [u8; 16],
    ) -> Result<ReinstateOutcome, TransportError> {
        self.inner.reinstate_device(device_id).await
    }

    async fn device_standings(
        &mut self,
        devices: &[[u8; 16]],
    ) -> Result<sunrise_sync::DeviceStandings, TransportError> {
        self.inner.device_standings(devices).await
    }

    async fn tell_revocation(
        &mut self,
        told: &sunrise_sync::ToldRevocation,
    ) -> Result<bool, TransportError> {
        self.inner.tell_revocation(told).await
    }

    async fn relay_heads(
        &mut self,
        streams: &[[u8; 16]],
    ) -> Result<sunrise_sync::RelayHeads, TransportError> {
        self.inner.relay_heads(streams).await
    }

    async fn blob_init(
        &mut self,
        stream_id: &[u8; 16],
        chunk_count: u32,
        size_bytes: u64,
    ) -> Result<String, TransportError> {
        self.inner
            .blob_init(stream_id, chunk_count, size_bytes)
            .await
    }

    async fn blob_put_chunk(
        &mut self,
        upload_id: &str,
        chunk_idx: u32,
        bytes: &[u8],
    ) -> Result<(), TransportError> {
        self.inner.blob_put_chunk(upload_id, chunk_idx, bytes).await
    }

    async fn blob_finalize(
        &mut self,
        upload_id: &str,
        ciphertext_hash: &[u8; 32],
        chunk_hashes: &[[u8; 32]],
    ) -> Result<BlobCommit, TransportError> {
        self.inner
            .blob_finalize(upload_id, ciphertext_hash, chunk_hashes)
            .await
    }

    async fn blob_upload_status(
        &mut self,
        upload_id: &str,
    ) -> Result<Option<Vec<u32>>, TransportError> {
        self.inner.blob_upload_status(upload_id).await
    }

    async fn blob_fetch_chunk(
        &mut self,
        blob_id: &[u8; 16],
        chunk_idx: u32,
        grant: Option<&[u8; 16]>,
    ) -> Result<BlobChunk, TransportError> {
        self.inner.blob_fetch_chunk(blob_id, chunk_idx, grant).await
    }

    async fn blob_delete(
        &mut self,
        blob_id: &[u8; 16],
        removed: &RemovedBlob,
    ) -> Result<BlobRemoval, TransportError> {
        self.inner.blob_delete(blob_id, removed).await
    }

    async fn blob_restore(&mut self, blob_id: &[u8; 16]) -> Result<BlobRestored, TransportError> {
        self.inner.blob_restore(blob_id).await
    }

    async fn blobs_missing(&mut self, blobs: &[[u8; 16]]) -> Result<Vec<[u8; 16]>, TransportError> {
        self.inner.blobs_missing(blobs).await
    }

    async fn blob_restores_told(&mut self, as_of_ms: Option<u64>) -> Result<u64, TransportError> {
        self.inner.blob_restores_told(as_of_ms).await
    }

    /// Unwrapped: a kick ends the session, and the transfers with it.
    fn blob_channel(&self, bearer: Option<&str>) -> Option<BoxTransport> {
        self.inner.blob_channel(bearer)
    }

    async fn snapshot_latest_granted(
        &mut self,
        stream_id: &[u8; 16],
        grant: &[u8; 16],
    ) -> Result<Option<sunrise_sync::SnapshotPin>, TransportError> {
        self.inner.snapshot_latest_granted(stream_id, grant).await
    }

    async fn snapshot_latest(
        &mut self,
        stream_id: &[u8; 16],
    ) -> Result<Option<sunrise_sync::SnapshotPin>, TransportError> {
        self.inner.snapshot_latest(stream_id).await
    }

    async fn snapshot_pin(
        &mut self,
        stream_id: &[u8; 16],
        blob_id: &[u8; 16],
        replaces: Option<&[u8; 16]>,
    ) -> Result<sunrise_sync::SnapshotPinned, TransportError> {
        self.inner.snapshot_pin(stream_id, blob_id, replaces).await
    }

    async fn key_bundle_latest(
        &mut self,
    ) -> Result<Option<sunrise_sync::KeyBundlePin>, TransportError> {
        self.inner.key_bundle_latest().await
    }

    async fn key_bundle_pin(
        &mut self,
        blob_id: &[u8; 16],
        manifest_digest: &[u8; 32],
        replaces: Option<&[u8; 16]>,
    ) -> Result<sunrise_sync::KeyBundlePinned, TransportError> {
        self.inner
            .key_bundle_pin(blob_id, manifest_digest, replaces)
            .await
    }

    async fn identity_chain_latest(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        self.inner.identity_chain_latest().await
    }

    async fn identity_chain_pin(
        &mut self,
        chain: &[u8],
        replaces: Option<&[u8; 32]>,
    ) -> Result<sunrise_sync::IdentityChainPinned, TransportError> {
        self.inner.identity_chain_pin(chain, replaces).await
    }

    async fn recovery_blob_replace(&mut self, blob: &[u8]) -> Result<(), TransportError> {
        self.inner.recovery_blob_replace(blob).await
    }
}

/// Build the factory the sync driver dials with, once per connection attempt
/// (initial connect and every reconnect): the real [`SseTransport`] to `url`,
/// Server-Sent Events downstream and typed `POST` upstream (ADR-0023).
///
/// The factory holds no bearer: the driver reads the core's sync credential on
/// every attempt and hands the read over, so a reconnect after a renewal
/// presents the *current* token, and the driver knows which version each
/// attempt carried. `signer` — the ADR-0022 device binding — is cloned per
/// attempt for the same reason: a reconnect is a new transport and has to
/// carry the binding too, and the route where that matters most is the
/// revocation `DELETE`, which runs on whatever connection the driver holds at
/// the time.
///
/// With a `link`, every transport goes out through it, which is what lets
/// [`sync_once`] count and end them.
#[must_use]
pub fn sse_factory(
    url: &str,
    signer: Option<Arc<dyn DeviceSigner>>,
    link: Option<SyncLink>,
) -> TransportFactory {
    let url = url.to_string();
    Arc::new(move |read: CredentialRead| {
        let url = url.clone();
        let signer = signer.clone();
        let link = link.clone();
        Box::pin(async move {
            let t = SseTransport::connect_with_bearer(&url, read.bearer());
            let t = match signer {
                Some(s) => t.with_device_signer(s),
                None => t,
            };
            let t: BoxTransport = Box::new(t);
            Ok(match link {
                Some(link) => link.wrap(t),
                None => t,
            })
        }) as ConnectFuture
    })
}

/// A client's way to end a [`sync_once`] early.
///
/// One-way and sticky: a handle cancelled before [`sync_once`] is called makes
/// that call return at once, and a cancelled handle stays cancelled.
#[derive(Debug)]
pub struct SyncCancel {
    cancelled: watch::Sender<bool>,
}

impl Default for SyncCancel {
    fn default() -> Self {
        Self::new()
    }
}

impl SyncCancel {
    /// A handle nobody has cancelled yet.
    #[must_use]
    pub fn new() -> Self {
        Self {
            cancelled: watch::Sender::new(false),
        }
    }

    /// End the [`sync_once`] this handle was passed to, or the next one.
    /// Idempotent.
    pub fn cancel(&self) {
        self.cancelled.send_replace(true);
    }

    /// Whether [`Self::cancel`] has been called.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        *self.cancelled.borrow()
    }

    /// Resolves once the handle is cancelled.
    pub async fn cancelled(&self) {
        let mut rx = self.cancelled.subscribe();
        // The sender lives as long as `self`, so the wait cannot fail; if it
        // somehow did, treating it as a cancel ends the call rather than
        // stranding it.
        let _ = rx.wait_for(|c| *c).await;
    }
}

/// What one [`sync_once`] achieved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncOnceReport {
    /// A session dialled during this call caught up on every stream and
    /// emptied the outbox. `false` when the budget ran out first, or the
    /// relay refused in a way reconnecting will not fix.
    pub completed: bool,
    /// Changes the vault published while this call ran, inbound and local
    /// alike.
    pub changes: u64,
    /// Local ops still waiting for the relay's ack when the call returned.
    pub outbox_pending: u32,
    /// The driver's state when the call returned.
    pub state: SyncState,
}

/// Why the sync status could not be read.
#[derive(Debug, thiserror::Error)]
pub enum SyncStatusError {
    /// The core refused the read: closed, chiefly.
    #[error(transparent)]
    Core(#[from] CoreError),
    /// The status query answered with something else.
    #[error("SyncStatus answered with {0}")]
    Unexpected(String),
}

/// The driver's status now, outbox count included.
///
/// # Errors
/// [`SyncStatusError`].
pub async fn sync_status_now(core: &Core) -> Result<SyncStatus, SyncStatusError> {
    match core.query(Query::SyncStatus).await? {
        QueryResult::SyncStatus(status) => Ok(status),
        other => Err(SyncStatusError::Unexpected(format!("{other:?}"))),
    }
}

/// Whether a status settles a [`sync_once`]: `Some(true)` caught up,
/// `Some(false)` will not catch up in this call, `None` keep waiting.
///
/// Only a session dialled after the call began may settle it. Before that,
/// `Live` is the session the app was suspended with, and `Stopped` or
/// `Degraded` are what an earlier session left behind — the fresh credential
/// the call just wrote may already be about to clear them.
#[must_use]
pub fn settled(status: &SyncStatus, fresh: bool) -> Option<bool> {
    if !fresh {
        return None;
    }
    match status.state {
        SyncState::Live if status.outbox_pending == 0 => Some(true),
        // A terminal refusal parks the driver until the credential changes,
        // and a cursor gap latches for the life of the session: neither ends
        // inside this budget, so waiting it out only spends the OS's time.
        state if ends_the_wait(state) => Some(false),
        _ => None,
    }
}

/// Whether `state` ends a [`wait_until_caught_up`] before its budget: the
/// session will not become `Live` by waiting.
///
/// `Stopped` parks the driver until the credential is replaced, and
/// `Degraded` means the relay cannot supply ops this device lacks. Every
/// other state may still become `Live`.
#[must_use]
pub const fn ends_the_wait(state: SyncState) -> bool {
    matches!(state, SyncState::Stopped | SyncState::Degraded)
}

/// Bring `core` level with the relay once, within `budget_ms`, and report
/// what happened.
///
/// `start` starts the driver if nothing has and hands it the current bearer;
/// it must dial through `link`. Then every session dialled before the call is
/// ended, and this waits for a session dialled after it to report `Live` with
/// an empty outbox, and spends what is left of the budget on the attachments
/// still on their way. Bounded by `budget_ms`, and idempotent: a second call with
/// nothing new on either side completes with `changes == 0`. The driver keeps
/// running when this returns.
///
/// Cancelling `cancel` ends the wait at once with `completed == false`, and
/// nothing else. A handle already cancelled when the call begins starts
/// nothing.
///
/// # Errors
/// What `start` and a status read raise. An unreachable relay is not an
/// error: it is `completed == false` with the state the driver reached.
pub async fn sync_once<E: From<SyncStatusError>>(
    core: &Core,
    link: &SyncLink,
    budget_ms: u64,
    cancel: &SyncCancel,
    start: impl FnOnce() -> Result<(), E>,
) -> Result<SyncOnceReport, E> {
    // Subscribed before anything moves, so nothing the driver does from here
    // on is missed by either count.
    let mut changes = core.changes();
    let mut updates = core.sync_status();
    let dialled_before = link.dialled();

    let mut completed = false;
    if !cancel.is_cancelled() {
        start()?;
        // Nothing dialled yet means no session from before this call exists:
        // the driver `start` may just have started is dialling the fresh one,
        // and kicking it would only cost a reconnect.
        if dialled_before > 0 {
            link.kick();
        }
        // A driver the app was suspended in the middle of a reconnect delay
        // would otherwise finish that delay — up to thirty seconds, more than
        // the whole budget — before dialling the fresh session.
        core.wake_sync();

        let wait = async {
            loop {
                // The dial count before the status, never after: a reconnect
                // landing between the two reads would otherwise let the kicked
                // session's stale `Live` pass as fresh.
                let fresh = link.dialled() > dialled_before;
                let status = sync_status_now(core).await?;
                if let Some(done) = settled(&status, fresh) {
                    completed = done;
                    if done {
                        // The rest of the budget is the attachments', which
                        // move beside the session. Running out of it with a
                        // file half sent is no failure: the next call goes on
                        // from there.
                        core.attachment_transfers_settled().await;
                    }
                    return Ok::<(), SyncStatusError>(());
                }
                tokio::select! {
                    _ = updates.recv() => {}
                    () = tokio::time::sleep(STATUS_POLL) => {}
                }
            }
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => {}
            done = tokio::time::timeout(Duration::from_millis(budget_ms), wait) => {
                done.unwrap_or(Ok(()))?;
            }
        }
    }

    let mut changed = 0u64;
    loop {
        match changes.try_recv() {
            Ok(_) => changed = changed.saturating_add(1),
            // Dropped for falling behind is still a change that happened.
            Err(TryRecvError::Lagged(skipped)) => changed = changed.saturating_add(skipped),
            Err(TryRecvError::Empty | TryRecvError::Closed) => break,
        }
    }
    let status = sync_status_now(core).await?;
    Ok(SyncOnceReport {
        completed,
        changes: changed,
        outbox_pending: status.outbox_pending,
        state: status.state,
    })
}

/// Wait, against the core's clock, until the driver already running reports
/// `Live` with an empty outbox, reports a state that [`ends_the_wait`]
/// (`Stopped`, `Degraded`), or `budget_ms` passes.
///
/// `on_status` hears every status read, before it is judged, so a caller can
/// report progress — an outbox draining, a replay applying — as it goes.
/// `Ok(Err(last))` carries the status read last: one whose state
/// [`ends_the_wait`] when the session will not go live by waiting, any other
/// when the budget ran out.
///
/// What `sunrise sync --once` and a recovery's replay wait (§Recovery flow
/// step 8) both are. Unlike [`sync_once`] it accepts the session that is
/// already up: both callers started the driver themselves a moment before.
///
/// The budget runs on [`Core::now_ms`], not on the tokio timer that paces the
/// reads between it: the deadline passes only as the core's clock advances.
/// Against a clock that never moves, a budget above zero never runs out, and
/// only a status that is caught up or [`ends_the_wait`] returns. A caller
/// that needs a bound in real time wraps the call in its own timeout.
///
/// # Errors
/// A status read that failed.
pub async fn wait_until_caught_up(
    core: &Core,
    budget_ms: u64,
    on_status: &mut (dyn FnMut(&SyncStatus) + Send),
) -> Result<Result<(), SyncStatus>, SyncStatusError> {
    let deadline = core.now_ms().saturating_add(budget_ms);
    loop {
        let status = sync_status_now(core).await?;
        on_status(&status);
        if status.state == SyncState::Live && status.outbox_pending == 0 {
            return Ok(Ok(()));
        }
        if ends_the_wait(status.state) || core.now_ms() >= deadline {
            return Ok(Err(status));
        }
        tokio::time::sleep(STATUS_POLL).await;
    }
}

#[cfg(test)]
pub(crate) mod tests;
