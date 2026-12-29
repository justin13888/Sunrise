//! The driver's live state, shared with `Core` across the task boundary.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use parking_lot::Mutex;
use tokio::sync::{broadcast, Notify};

use crate::engine::Reach;
use crate::events::{RelayBehind, RelayRepair, StreamNeedsUpdate, SyncStatus};
use sunrise_sync::SyncState;

#[derive(Debug)]
struct SharedState {
    state: SyncState,
    outbox_pending: u64,
    last_sync_ms: Option<u64>,
    /// Distinct originating device ids observed in inbound ops this session.
    peers: HashSet<[u8; 16]>,
    /// How far this session's replay has got, and how far it has to go.
    replay: ReplayLedger,
    /// The code the relay refused the most recent attempt with, until a
    /// session handshakes. Not part of [`SyncStatus`], which crosses the FFI:
    /// it is read through `Core::sync_last_refusal` (#1036).
    last_refusal: Option<&'static str>,
    /// The held shares the latest `Subscribe` named, by the owner's Stream
    /// id, each with the identity it was accepted from: a frame on one of
    /// these ids is the share's, applied in its replica (#1341).
    granted: HashMap<[u8; 16], [u8; 16]>,
    /// Shares left out of a `Subscribe` because one of the account's own
    /// streams has their id, already said once for this driver.
    collisions_reported: HashSet<([u8; 16], [u8; 16])>,
    /// Streams this session found a newer build's snapshot of, each with the
    /// identity that shares it (ADR-0083 §4).
    needs_update: Vec<StreamNeedsUpdate>,
    /// Whether `Degraded` stands for a gap that is not one of those.
    other_gaps: bool,
    /// Whether the relay reported a gap without naming its stream. Nothing
    /// can recover that one, so [`Self::other_gaps`] stays set with it.
    unnamed_gap: bool,
    /// The streams the relay lost ops of, in this process
    /// ([`SyncStatus::relay_behind`]).
    relay_behind: BTreeMap<[u8; 16], RelayRepair>,
    /// How far, by stream, a pinned record has yet to reach before the relay has
    /// back what it lost ([`SyncShared::note_relay_lost`]).
    relay_lost: BTreeMap<[u8; 16], Reach>,
    /// Whether the relay is too old to erase a file. Outlives a session: the
    /// next one asks again, and says only what changed.
    relay_keeps_files: bool,
}

/// A session's catch-up, counted in ops (#459).
///
/// The relay states, before it replays a stream, how many ops that replay
/// will deliver (`BacklogPayload`). Each statement replaces the last for its
/// stream, because a re-`Subscribe` reopens the stream and the relay states
/// again from the new cursors; each replayed `OpBatch` counts down its
/// stream's share; `CaughtUp` zeroes it. A relay that predates the statement
/// leaves `remaining` empty, which is "no total", not "nothing left".
#[derive(Debug, Default)]
struct ReplayLedger {
    /// Ops the relay has said it will still send, per stream it has stated.
    remaining: HashMap<[u8; 16], u64>,
    /// Ops received while the session was catching up.
    applied: u64,
}

/// Live, shared sync state. Read by `Core::query(SyncStatus)`; written by the
/// driver, which broadcasts a fresh [`SyncStatus`] snapshot on every change.
#[derive(Debug)]
pub(crate) struct SyncShared {
    inner: Mutex<SharedState>,
    sync_tx: broadcast::Sender<SyncStatus>,
    /// Poked by `Core::submit` (when sync is active) so the driver drains the
    /// outbox immediately instead of waiting for the next inbound frame.
    submit: Notify,
    /// Poked by `Core::wake_sync` so a driver waiting out a reconnect delay
    /// dials now. `notify_one`, so a wake that lands just before the driver
    /// starts waiting is kept rather than lost.
    pub(super) reconnect: Notify,
    shutdown_notify: Notify,
    shutdown: AtomicBool,
    active: AtomicBool,
}

impl SyncShared {
    pub(crate) fn new(sync_tx: broadcast::Sender<SyncStatus>, pending: u64) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(SharedState {
                state: SyncState::Disconnected,
                outbox_pending: pending,
                last_sync_ms: None,
                peers: HashSet::new(),
                replay: ReplayLedger::default(),
                last_refusal: None,
                granted: HashMap::new(),
                collisions_reported: HashSet::new(),
                needs_update: Vec::new(),
                other_gaps: false,
                unnamed_gap: false,
                relay_behind: BTreeMap::new(),
                relay_lost: BTreeMap::new(),
                relay_keeps_files: false,
            }),
            sync_tx,
            submit: Notify::new(),
            reconnect: Notify::new(),
            shutdown_notify: Notify::new(),
            shutdown: AtomicBool::new(false),
            active: AtomicBool::new(false),
        })
    }

    fn status_of(s: &SharedState) -> SyncStatus {
        SyncStatus {
            state: s.state,
            outbox_pending: u32::try_from(s.outbox_pending).unwrap_or(u32::MAX),
            peer_devices: u32::try_from(s.peers.len()).unwrap_or(u32::MAX),
            last_sync_ms: s.last_sync_ms,
            replay_applied: s.replay.applied,
            replay_remaining: Self::remaining_of(s),
            needs_update: s.needs_update.clone(),
            other_gaps: s.other_gaps,
            relay_keeps_files: s.relay_keeps_files,
            // In the vault, which this has no hold of: `Query::SyncStatus` reads
            // it there.
            forked: Vec::new(),
            relay_behind: Self::behind_of(s),
            missing_ops: 0,
            skipped: 0,
        }
    }

    fn behind_of(s: &SharedState) -> Vec<RelayBehind> {
        let named = |(stream_id, repair): (&[u8; 16], &RelayRepair)| RelayBehind {
            stream_id: *stream_id,
            name: None,
            repair: *repair,
        };
        s.relay_behind.iter().map(named).collect()
    }

    /// [`SyncStatus::relay_behind`], without names.
    pub(crate) fn relay_behind(&self) -> Vec<RelayBehind> {
        Self::behind_of(&self.inner.lock())
    }

    /// The relay lost ops of `stream`, and `repair` is what comes of it.
    pub(crate) fn note_relay_behind(&self, stream: [u8; 16], repair: RelayRepair) {
        let mut s = self.inner.lock();
        if s.relay_behind.insert(stream, repair) == Some(repair) {
            return;
        }
        let snap = Self::status_of(&s);
        drop(s);
        let _ = self.sync_tx.send(snap);
    }

    /// Whether the relay was said to be behind on `stream`, and not since that
    /// it has everything back.
    pub(crate) fn relay_repair_is_open(&self, stream: &[u8; 16]) -> bool {
        let s = self.inner.lock();
        let repair = s.relay_behind.get(stream);
        repair.is_some_and(|repair| *repair != RelayRepair::Restored)
    }

    /// Add `lost`, what a session found only a snapshot record can bring back of
    /// `stream`, to what earlier ones found and no pin was seen to carry since.
    /// Returns all of it.
    ///
    /// It outlives the session that found it, since a later one may not find it
    /// again: an op sent meanwhile raises the relay's head past what is lost.
    pub(crate) fn note_relay_lost(&self, stream: [u8; 16], lost: Reach) -> Reach {
        let mut s = self.inner.lock();
        if lost.is_empty() {
            return s.relay_lost.get(&stream).cloned().unwrap_or_default();
        }
        let all = s.relay_lost.entry(stream).or_default();
        for (device, seq) in lost {
            let known = all.entry(device).or_default();
            *known = seq.max(*known);
        }
        all.clone()
    }

    /// The record pinned for `stream` carries all [`Self::note_relay_lost`] was
    /// told of.
    pub(crate) fn note_relay_lost_is_pinned(&self, stream: &[u8; 16]) {
        self.inner.lock().relay_lost.remove(stream);
    }

    /// The relay has back what it lost of `stream`. It is not news where nothing
    /// was said to be missing: another device had put it there already.
    pub(crate) fn note_relay_restored(&self, stream: [u8; 16]) {
        self.note_relay_lost_is_pinned(&stream);
        let said = self.inner.lock().relay_behind.contains_key(&stream);
        if said {
            self.note_relay_behind(stream, RelayRepair::Restored);
        }
    }

    /// What the relay has stated is still to come this session: zero once
    /// every stated stream has caught up, and `None` before any statement,
    /// which is all a relay too old to state one ever leaves.
    ///
    /// Not cleared at `Live`. A poller can miss the whole catch-up between two
    /// reads, and the snapshot after it must still say the total was known.
    fn remaining_of(s: &SharedState) -> Option<u64> {
        if s.replay.remaining.is_empty() {
            return None;
        }
        Some(s.replay.remaining.values().sum())
    }

    /// A fresh session: nothing applied, nothing stated, and every gap to be
    /// asked about again.
    pub(super) fn reset_replay(&self) {
        let mut s = self.inner.lock();
        s.replay = ReplayLedger::default();
        s.needs_update.clear();
    }

    /// `stream`'s snapshot is a newer build's (ADR-0083 §4). One of the
    /// account's own latches [`SyncState::Degraded`], as any gap does; one
    /// `granter` shares does not, since the account's own data is whole.
    pub(crate) fn mark_needs_update(&self, stream: [u8; 16], granter: Option<[u8; 16]>) {
        let mut s = self.inner.lock();
        if granter.is_none() {
            s.state = SyncState::Degraded;
        }
        if !s
            .needs_update
            .iter()
            .any(|n| n.stream_id == stream && n.granter_identity_id == granter)
        {
            s.needs_update.push(StreamNeedsUpdate {
                stream_id: stream,
                granter_identity_id: granter,
                name: None,
            });
        }
        let snap = Self::status_of(&s);
        drop(s);
        let _ = self.sync_tx.send(snap);
    }

    /// `stream`, own or shared, no longer waits for an update: another record
    /// was pinned in its place, or its gap closed. The two are never one id in
    /// a session, so no granter is asked for.
    pub(crate) fn clear_needs_update(&self, stream: &[u8; 16]) {
        let mut s = self.inner.lock();
        let before = s.needs_update.len();
        s.needs_update.retain(|n| n.stream_id != *stream);
        if s.needs_update.len() == before {
            return;
        }
        let snap = Self::status_of(&s);
        drop(s);
        let _ = self.sync_tx.send(snap);
    }

    /// Whether a gap the relay named no stream for is open.
    pub(crate) fn has_unnamed_gap(&self) -> bool {
        self.inner.lock().unnamed_gap
    }

    /// `(needs_update, other_gaps)`, served to `Core::query(SyncStatus)`
    /// beside [`Self::status_fields`].
    pub(crate) fn gap_fields(&self) -> (Vec<StreamNeedsUpdate>, bool) {
        let s = self.inner.lock();
        (s.needs_update.clone(), s.other_gaps)
    }

    /// Whether the relay is too old to erase a file, served to
    /// `Core::query(SyncStatus)` beside [`Self::status_fields`].
    pub(crate) fn relay_keeps_files(&self) -> bool {
        self.inner.lock().relay_keeps_files
    }

    /// The relay did, or did not, know what it was told about removed files.
    pub(crate) fn set_relay_keeps_files(&self, keeps: bool) {
        let mut s = self.inner.lock();
        if s.relay_keeps_files == keeps {
            return;
        }
        s.relay_keeps_files = keeps;
        let snap = Self::status_of(&s);
        drop(s);
        let _ = self.sync_tx.send(snap);
    }

    /// Whether the account's own `stream` waits only for an update.
    pub(crate) fn own_needs_update(&self, stream: &[u8; 16]) -> bool {
        self.inner
            .lock()
            .needs_update
            .iter()
            .any(|n| n.stream_id == *stream && n.granter_identity_id.is_none())
    }

    /// Every gap still open on a named stream is one an update fills.
    pub(crate) fn clear_other_gaps(&self) {
        let mut s = self.inner.lock();
        if !s.other_gaps || s.unnamed_gap {
            return;
        }
        s.other_gaps = false;
        let snap = Self::status_of(&s);
        drop(s);
        let _ = self.sync_tx.send(snap);
    }

    /// The relay stated that `stream`'s replay will deliver `ops`.
    pub(super) fn note_backlog(&self, stream: [u8; 16], ops: u64) {
        self.inner.lock().replay.remaining.insert(stream, ops);
    }

    /// `ops` arrived on `stream`.
    pub(super) fn note_replayed(&self, stream: [u8; 16], ops: u64) {
        let mut s = self.inner.lock();
        if s.state == SyncState::CatchingUp {
            s.replay.applied = s.replay.applied.saturating_add(ops);
        }
        if let Some(left) = s.replay.remaining.get_mut(&stream) {
            *left = left.saturating_sub(ops);
        }
    }

    /// `stream`'s replay is complete, whatever was stated for it.
    pub(super) fn note_stream_caught_up(&self, stream: [u8; 16]) {
        if let Some(left) = self.inner.lock().replay.remaining.get_mut(&stream) {
            *left = 0;
        }
    }

    /// `(replay_applied, replay_remaining)`, served to `Core::query(SyncStatus)`
    /// beside [`Self::status_fields`].
    pub(crate) fn replay_fields(&self) -> (u64, Option<u64>) {
        let s = self.inner.lock();
        (s.replay.applied, Self::remaining_of(&s))
    }

    pub(crate) fn set_state(&self, new: SyncState) {
        let mut s = self.inner.lock();
        if s.state == new {
            return;
        }
        s.state = new;
        if new != SyncState::Degraded {
            s.other_gaps = false;
            s.unnamed_gap = false;
        }
        let snap = Self::status_of(&s);
        drop(s);
        let _ = self.sync_tx.send(snap);
    }

    /// Latch [`SyncState::Degraded`]: the relay has reported ops it can no
    /// longer supply.
    ///
    /// Cleared within the session only by the gap closing, which
    /// [`GapRecovery`](crate::snapshot_sync::GapRecovery) decides: any other
    /// `Live` would be a lie. A gap whose stream the relay did not name never
    /// does. It also clears on reconnect, because the next `Subscribe` re-asks
    /// the question: if the ops are still unavailable the relay reports the
    /// gap again and this re-latches.
    pub(crate) fn mark_degraded(&self) {
        let mut s = self.inner.lock();
        if s.state == SyncState::Degraded && s.other_gaps {
            return;
        }
        s.state = SyncState::Degraded;
        s.other_gaps = true;
        let snap = Self::status_of(&s);
        drop(s);
        let _ = self.sync_tx.send(snap);
    }

    /// [`Self::mark_degraded`], for a gap whose stream the relay did not name.
    pub(crate) fn mark_unnamed_gap(&self) {
        self.inner.lock().unnamed_gap = true;
        self.mark_degraded();
    }

    pub(crate) fn set_pending(&self, n: u64) {
        let mut s = self.inner.lock();
        if s.outbox_pending == n {
            return;
        }
        s.outbox_pending = n;
        let snap = Self::status_of(&s);
        drop(s);
        let _ = self.sync_tx.send(snap);
    }

    pub(super) fn note_peer(&self, device_id: [u8; 16]) {
        let mut s = self.inner.lock();
        if !s.peers.insert(device_id) {
            return;
        }
        let snap = Self::status_of(&s);
        drop(s);
        let _ = self.sync_tx.send(snap);
    }

    pub(super) fn mark_synced(&self, ms: u64) {
        let mut s = self.inner.lock();
        s.last_sync_ms = Some(ms);
        let snap = Self::status_of(&s);
        drop(s);
        let _ = self.sync_tx.send(snap);
    }

    /// Fields served to `Core::query(SyncStatus)` alongside the DB-authoritative
    /// outbox count: `(state, last_sync_ms, peer_devices)`.
    pub(crate) fn status_fields(&self) -> (SyncState, Option<u64>, u32) {
        let s = self.inner.lock();
        (
            s.state,
            s.last_sync_ms,
            u32::try_from(s.peers.len()).unwrap_or(u32::MAX),
        )
    }

    /// The relay refused an attempt with `code`.
    pub(super) fn note_refusal(&self, code: &'static str) {
        self.inner.lock().last_refusal = Some(code);
    }

    /// A session handshaked: whatever refused an earlier attempt is over.
    pub(super) fn clear_refusal(&self) {
        self.inner.lock().last_refusal = None;
    }

    /// A `Subscribe` naming exactly these shares, `(stream, granter)`, is
    /// what the relay now serves.
    pub(crate) fn set_granted(&self, granted: impl IntoIterator<Item = ([u8; 16], [u8; 16])>) {
        self.inner.lock().granted = granted.into_iter().collect();
    }

    /// The identity whose share `stream` is read as, when the session reads
    /// it through a grant.
    pub(crate) fn granter_of(&self, stream: &[u8; 16]) -> Option<[u8; 16]> {
        self.inner.lock().granted.get(stream).copied()
    }

    /// The owner's Streams the session reads through a grant.
    pub(crate) fn granted_streams(&self) -> Vec<[u8; 16]> {
        self.inner.lock().granted.keys().copied().collect()
    }

    /// Whether the share `(granter, stream)` was not yet said to be left out
    /// for its id; true once per share.
    pub(crate) fn first_collision(&self, granter: [u8; 16], stream: [u8; 16]) -> bool {
        self.inner
            .lock()
            .collisions_reported
            .insert((granter, stream))
    }

    /// The code the relay refused the latest attempt with, while no session
    /// has handshaked since.
    pub(crate) fn last_refusal(&self) -> Option<&'static str> {
        self.inner.lock().last_refusal
    }

    pub(crate) fn current_state(&self) -> SyncState {
        self.inner.lock().state
    }

    pub(crate) fn mark_active(&self) {
        self.active.store(true, Ordering::SeqCst);
    }

    pub(crate) fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    pub(crate) fn poke_submit(&self) {
        self.submit.notify_one();
    }

    pub(super) async fn submit_notified(&self) {
        self.submit.notified().await;
    }

    /// End the reconnect delay the driver is waiting out, or the next one it
    /// starts. One permit at most, however many wakes land: each skips one
    /// delay, never the schedule.
    pub(crate) fn wake_reconnect(&self) {
        self.reconnect.notify_one();
    }

    pub(crate) fn request_shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.shutdown_notify.notify_waiters();
    }

    pub(super) fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
    }

    /// Resolves when shutdown has been requested. Lost-wakeup-safe: re-checks
    /// the flag after arming the notification.
    pub(crate) async fn shutdown_notified(&self) {
        loop {
            if self.shutdown.load(Ordering::SeqCst) {
                return;
            }
            let fut = self.shutdown_notify.notified();
            tokio::pin!(fut);
            fut.as_mut().enable();
            if self.shutdown.load(Ordering::SeqCst) {
                return;
            }
            fut.await;
        }
    }
}
