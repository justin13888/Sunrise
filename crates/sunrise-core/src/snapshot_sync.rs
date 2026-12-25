//! A stream's snapshot record, carried to the devices that need it (issue
//! #462, [ADR-0068](../../../docs/11-adr/0068-a-streams-snapshot-travels-as-a-pinned-blob.md)).
//!
//! The record is written and applied by the engine (ADR-0059 §4). This module
//! is the two legs of its journey, both driven by the sync driver over the one
//! transport it holds:
//!
//! - **Publish.** The stream's compactor uploads its latest record through the
//!   blob routes, chunked at the relay's chunk ceiling, and pins it as the
//!   stream's latest. A record is a blob and not a frame because it outgrows
//!   the 4 MiB frame cap past a few thousand tasks. It never replaces a pinned
//!   record that covers an op its own does not ([`covers`]).
//! - **Recover.** A device the relay answers with `SYNC_CURSOR_GAP` — one
//!   offline past the relay's op retention, or a new device joining an old
//!   account, whose empty cursors are below everything retained — fetches the
//!   stream's pinned record, checks it is the blob the pin names, and applies
//!   it. Applying it raises the stream's floors and cursors to its frontier,
//!   so the re-subscribe that follows asks the relay only for what it still
//!   holds. [`recover_gaps`] runs that for every gap a session is told of.
//! - **Recover a share.** A gap on a Stream the session reads through a
//!   share is its replica's (ADR-0074 §6). [`recover_shared`] reads the
//!   owner's pin and its blob through the share's relay grant and applies the
//!   record in the replica (`Core::apply_shared_snapshot`). It never latches
//!   the account's own sync state.
//!
//! What the record proves is the engine's to check: its signature, its
//! writer, its frontier against this replica's own chain. This module checks
//! only that the bytes are the ones the relay pinned.

use std::collections::{HashMap, HashSet};

use ciborium::value::Value;
use sunrise_cbor::magic::{decode_prefix, MagicKind, MAGIC_LEN};
use sunrise_error::ErrorCode;
use sunrise_sync::{SnapshotPin, SyncState, Transport, TransportError};

use crate::bytes::hex_short;
use crate::core::{Core, CoreError};
use crate::engine::{EngineError, SnapshotApplied, SNAPSHOT_FORMAT_V};
use crate::sync_driver::{encode_subscribe_all, note_shared_gap as note_gap, Outgoing, SyncShared};

/// The largest chunk a record is uploaded in: the relay's per-chunk ceiling
/// (`crates/sunrise-server/src/api/blobs/mod.rs#MAX_CHUNK_BYTES`).
const CHUNK_BYTES: usize = 1024 * 1024;

/// A record this replica should publish.
#[derive(Debug, Clone)]
pub(crate) struct Publishable {
    /// The stream it is a snapshot of.
    pub(crate) stream: [u8; 16],
    /// Its content address on the relay, [`blob_id_of`] the record.
    pub(crate) blob_id: [u8; 16],
    /// The record, verbatim.
    pub(crate) record: Vec<u8>,
}

/// A record's address on the relay: the first sixteen bytes of BLAKE3 over
/// it, which is what the relay content-addresses a committed blob by.
pub(crate) fn blob_id_of(record: &[u8]) -> [u8; 16] {
    let hash = sunrise_crypto::ciphertext_hash(std::iter::once(record));
    let mut id = [0u8; 16];
    id.copy_from_slice(&hash[..16]);
    id
}

/// Publish every snapshot record this replica should (see
/// [`Core::snapshots_to_publish`]).
///
/// Failures are logged and left for the next tick, which asks again: nothing
/// is queued, because the record itself is the durable state and the relay's
/// pin is what says whether it arrived.
pub(crate) async fn publish<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    withheld: &mut Withheld,
) {
    let Ok(due) = core.snapshots_to_publish() else {
        return;
    };
    for Publishable {
        stream,
        blob_id,
        record,
    } in due
    {
        match publish_one(transport, &stream, &blob_id, &record, withheld).await {
            Ok(Published::Uploaded) => {
                core.note_snapshot_published(stream, blob_id);
                tracing::info!(
                    ev = "sync.snapshot.published",
                    stream_h = hex_short(&stream),
                    blob_h = hex_short(&blob_id),
                    n_bytes = record.len() as u64,
                    "this stream's snapshot record is pinned on the relay for devices that need it"
                );
            }
            Ok(Published::AlreadyPinned) => core.note_snapshot_published(stream, blob_id),
            Ok(Published::Withheld) => {}
            Err(TransportError::Unsupported) => return,
            Err(e) => tracing::warn!(
                ev = "sync.snapshot.publish_failed",
                err_code = "SYNC_NETWORK_UNAVAILABLE",
                err_kind = "transient",
                retryable = true,
                stream_h = hex_short(&stream),
                cause = %e,
                "a snapshot record did not reach the relay; the next tick tries again"
            ),
        }
    }
}

/// The records a session kept back, by stream: this replica's blob id, and
/// that of the pinned record it does not cover. Neither changes under its id,
/// so the pinned one is downloaded once for each such pair.
pub(crate) type Withheld = HashMap<[u8; 16], ([u8; 16], [u8; 16])>;

/// What publishing one record came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Published {
    /// It is pinned now.
    Uploaded,
    /// The relay already pinned it.
    AlreadyPinned,
    /// The relay pins a record that covers ops this one does not.
    Withheld,
}

/// Upload and pin one record, unless that would replace one that covers more.
///
/// A device back from an absence elects itself compactor again if its id is the
/// least, and writes a record on its first tick, which can come before it has
/// read what it missed. The relay deletes the blob a new pin replaces, so
/// pinning that record would destroy the only copy of ops the relay no longer
/// keeps, for this device and for every other behind it (#1530).
async fn publish_one<T: Transport + ?Sized>(
    transport: &mut T,
    stream: &[u8; 16],
    blob_id: &[u8; 16],
    record: &[u8],
    withheld: &mut Withheld,
) -> Result<Published, TransportError> {
    if let Some(pin) = transport.snapshot_latest(stream).await? {
        if pin.blob_id == *blob_id {
            return Ok(Published::AlreadyPinned);
        }
        let pair = (*blob_id, pin.blob_id);
        if withheld.get(stream) == Some(&pair) {
            return Ok(Published::Withheld);
        }
        match transport.blob_fetch(&pin.blob_id).await? {
            Some(pinned) if blob_id_of(&pinned) == pin.blob_id && !covers(record, &pinned) => {
                withheld.insert(*stream, pair);
                tracing::info!(
                    ev = "sync.snapshot.withheld",
                    stream_h = hex_short(stream),
                    blob_h = hex_short(&pin.blob_id),
                    "the relay pins a snapshot record that covers ops this device's does not, so it was not replaced"
                );
                return Ok(Published::Withheld);
            }
            Some(_) => {}
            // Replaced between the two reads: the next tick compares with the
            // record that replaced it. A blob that is gone while its pin
            // stands helps no device, and is replaced.
            None => {
                if transport.snapshot_latest(stream).await? != Some(pin) {
                    return Ok(Published::Withheld);
                }
            }
        }
    }
    let committed = upload(transport, stream, record).await?;
    transport.snapshot_pin(stream, &committed).await?;
    Ok(Published::Uploaded)
}

/// Whether the record `own` reaches at least as far as `pinned` for every
/// device in its frontier, so that replacing `pinned` with it loses nothing.
///
/// A record's frontier travels in clear, so this needs no key. A record a
/// newer build wrote is never covered, since this build cannot say what it
/// holds; one that is no record at all always is, since no device can apply it.
fn covers(own: &[u8], pinned: &[u8]) -> bool {
    let newer = decode_prefix(pinned)
        .is_ok_and(|m| m.kind == MagicKind::Snapshot && m.version > SNAPSHOT_FORMAT_V);
    if newer {
        return false;
    }
    let Some(pinned) = frontier(pinned) else {
        return true;
    };
    let Some(own) = frontier(own) else {
        return false;
    };
    pinned
        .iter()
        .all(|(device, seq)| own.get(device).is_some_and(|held| held >= seq))
}

/// The `seq` a snapshot record covers each device through: its field 5
/// (`docs/04-storage/compaction.md` §Snapshot record). `None` for bytes that
/// are not a record.
fn frontier(record: &[u8]) -> Option<HashMap<Vec<u8>, u64>> {
    let body = record.get(MAGIC_LEN..)?;
    let map: Value =
        sunrise_cbor::decode_canonical_within(body, sunrise_cbor::MAX_VALUE_DEPTH).ok()?;
    let (_, entries) = map
        .as_map()?
        .iter()
        .find(|(k, _)| k.as_integer() == Some(5.into()))?;
    entries
        .as_array()?
        .iter()
        .map(|entry| {
            let entry = entry.as_array()?;
            let device = entry.first()?.as_bytes()?.clone();
            let seq = entry.get(1)?.as_integer()?.try_into().ok()?;
            Some((device, seq))
        })
        .collect()
}

/// Upload `bytes` through the blob routes in chunks of at most the relay's
/// ceiling, filed under `stream`, and return the committed blob id.
///
/// Shared with the key bundle's publish (ADR-0069), which travels the same
/// way.
pub(crate) async fn upload<T: Transport + ?Sized>(
    transport: &mut T,
    stream: &[u8; 16],
    bytes: &[u8],
) -> Result<[u8; 16], TransportError> {
    let chunks: Vec<&[u8]> = bytes.chunks(CHUNK_BYTES).collect();
    let count = u32::try_from(chunks.len()).unwrap_or(u32::MAX);
    let upload = transport
        .blob_init(stream, count, bytes.len() as u64)
        .await?;
    for (idx, chunk) in chunks.iter().enumerate() {
        let idx = u32::try_from(idx).unwrap_or(u32::MAX);
        transport.blob_put_chunk(&upload, idx, chunk).await?;
    }
    let hashes: Vec<[u8; 32]> = chunks
        .iter()
        .map(|c| sunrise_crypto::ciphertext_hash(std::iter::once(*c)))
        .collect();
    let whole = sunrise_crypto::ciphertext_hash(std::iter::once(bytes));
    let commit = transport.blob_finalize(&upload, &whole, &hashes).await?;
    Ok(commit.blob_id)
}

/// What catching one gapped stream up from its snapshot came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Recovery {
    /// The record was applied: re-subscribe from the cursors it set.
    Applied,
    /// Not now, but it may work later: the record needs a key or a cert that
    /// another stream's catch-up brings, or the relay could not be reached.
    Deferred(&'static str),
    /// A newer build wrote the record: this build catches the stream up once
    /// it is updated (ADR-0083 §4).
    NeedsUpdate,
    /// Nothing this session can do: the relay pins no record, the one it
    /// pins adds nothing, or it was refused.
    Failed(&'static str),
    /// The relay still pins what this session last tried for the stream, or
    /// did not say: nothing was fetched, and what that attempt came to stands.
    Unchanged,
}

/// The pin a session last tried for each stream, `None` where there was no
/// record to try. A gap is asked about again on every re-subscribe, and a
/// record is fetched again only once the relay pins another
/// ([`already_tried`]).
pub(crate) type TriedPins = HashMap<[u8; 16], Option<[u8; 16]>>;

/// Whether reading the pin again found nothing new to try for `stream`. A
/// read that failed names no newer record either, so it leaves an earlier
/// attempt's outcome as it is.
fn already_tried<E>(
    tried: &TriedPins,
    stream: &[u8; 16],
    pin: &Result<Option<SnapshotPin>, E>,
) -> bool {
    tried.get(stream).is_some_and(|last| match pin {
        Ok(pin) => pin.as_ref().map(|p| p.blob_id) == *last,
        Err(_) => true,
    })
}

/// Fetch, check and apply `stream`'s pinned snapshot record, unless `tried`
/// holds it, and record the pin there. A caller forgets the pin of a deferred
/// record, since that same record may apply later.
pub(crate) async fn recover<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    stream: [u8; 16],
    tried: &mut TriedPins,
) -> Recovery {
    let latest = transport.snapshot_latest(&stream).await;
    if already_tried(tried, &stream, &latest) {
        return Recovery::Unchanged;
    }
    let pin = match latest {
        Ok(Some(pin)) => pin,
        Ok(None) => {
            tried.insert(stream, None);
            return Recovery::Failed("no_snapshot");
        }
        Err(TransportError::Unsupported) => {
            tried.insert(stream, None);
            return Recovery::Failed("unsupported");
        }
        Err(_) => return Recovery::Deferred("transport"),
    };
    let record = match transport.blob_fetch(&pin.blob_id).await {
        Ok(Some(bytes)) => bytes,
        // Replaced by a newer pin between the two reads; the next gap asks
        // again and finds that one.
        Ok(None) => return Recovery::Deferred("not_on_relay"),
        Err(TransportError::Unsupported) => return Recovery::Failed("unsupported"),
        Err(_) => return Recovery::Deferred("transport"),
    };
    tried.insert(stream, Some(pin.blob_id));
    if blob_id_of(&record) != pin.blob_id {
        return Recovery::Failed("rejected");
    }
    let outcome = match core.apply_stream_snapshot(&record) {
        Ok(SnapshotApplied::Applied { .. }) => Recovery::Applied,
        Ok(SnapshotApplied::Covered) => Recovery::Failed("covered"),
        Ok(SnapshotApplied::NoKey) => Recovery::Deferred("no_key"),
        Ok(SnapshotApplied::Pending { .. }) => Recovery::Deferred("pending"),
        Err(CoreError::Engine(EngineError::UnknownDevice)) => Recovery::Deferred("unknown_device"),
        Err(CoreError::Engine(EngineError::NewerBuild(_))) => Recovery::NeedsUpdate,
        Err(_) => Recovery::Failed("rejected"),
    };
    match outcome {
        Recovery::Applied => tracing::info!(
            ev = "sync.snapshot.recovered",
            stream_h = hex_short(&stream),
            blob_h = hex_short(&pin.blob_id),
            n_bytes = record.len() as u64,
            "a stream the relay could no longer replay was caught up from its snapshot record"
        ),
        Recovery::Deferred(reason) => tracing::warn!(
            ev = "sync.snapshot.deferred",
            stream_h = hex_short(&stream),
            reason,
            "a stream's snapshot record cannot be applied yet; the next gap report tries again"
        ),
        Recovery::NeedsUpdate | Recovery::Failed(_) | Recovery::Unchanged => {}
    }
    outcome
}

/// Fetch, check and apply the owner's pinned snapshot record of `stream`, a
/// Stream shared with this account by `granter`, in the share's replica,
/// reading the pin and its blob through the share's relay grant (ADR-0074
/// §6).
pub(crate) async fn recover_shared<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    granter: [u8; 16],
    stream: [u8; 16],
    tried: &mut TriedPins,
) -> Recovery {
    let Ok(Some(grant)) = core.shared_relay_grant(granter, stream) else {
        return Recovery::Failed("no_grant");
    };
    let latest = transport.snapshot_latest_granted(&stream, &grant).await;
    if already_tried(tried, &stream, &latest) {
        return Recovery::Unchanged;
    }
    let refused = |tried: &mut TriedPins, reason| {
        tried.insert(stream, None);
        Recovery::Failed(reason)
    };
    let pin = match latest {
        Ok(Some(pin)) => pin,
        Ok(None) => return refused(tried, "no_snapshot"),
        Err(TransportError::Unsupported) => return refused(tried, "unsupported"),
        Err(e) if is_grant_refusal(&e) => return refused(tried, "grant_revoked"),
        Err(_) => return Recovery::Deferred("transport"),
    };
    let record = match transport.blob_fetch_granted(&pin.blob_id, &grant).await {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Recovery::Deferred("not_on_relay"),
        Err(TransportError::Unsupported) => return Recovery::Failed("unsupported"),
        Err(e) if is_grant_refusal(&e) => return Recovery::Failed("grant_revoked"),
        Err(_) => return Recovery::Deferred("transport"),
    };
    tried.insert(stream, Some(pin.blob_id));
    if blob_id_of(&record) != pin.blob_id {
        return Recovery::Failed("rejected");
    }
    let outcome = match core.apply_shared_snapshot(granter, stream, &record) {
        Ok(SnapshotApplied::Applied { .. }) => Recovery::Applied,
        Ok(SnapshotApplied::Covered) => Recovery::Failed("covered"),
        Ok(SnapshotApplied::NoKey) => Recovery::Deferred("no_key"),
        Ok(SnapshotApplied::Pending { .. }) => Recovery::Deferred("pending"),
        Err(CoreError::Engine(EngineError::UnknownDevice)) => Recovery::Deferred("unknown_device"),
        Err(CoreError::Engine(EngineError::NewerBuild(_))) => Recovery::NeedsUpdate,
        Err(_) => Recovery::Failed("rejected"),
    };
    match outcome {
        Recovery::Applied => tracing::info!(
            ev = "sync.share.snapshot_recovered",
            stream_h = hex_short(&stream),
            blob_h = hex_short(&pin.blob_id),
            n_bytes = record.len() as u64,
            "a shared Stream the relay could no longer replay was caught up from the owner's snapshot record"
        ),
        Recovery::Deferred(reason) => tracing::warn!(
            ev = "sync.share.snapshot_deferred",
            stream_h = hex_short(&stream),
            reason,
            "a shared Stream's snapshot record cannot be applied in its replica yet; the next gap report tries again"
        ),
        Recovery::NeedsUpdate | Recovery::Failed(_) | Recovery::Unchanged => {}
    }
    outcome
}

/// Whether `e` is the relay refusing the grant a read named.
fn is_grant_refusal(e: &TransportError) -> bool {
    matches!(e, TransportError::Server { code, .. } if *code == ErrorCode::RelayGrantRevoked.as_str())
}

/// The gap reason of a stream whose record a newer build wrote.
const NEWER_BUILD: &str = "newer_build";

/// Say that one of the account's own streams stays behind, and why.
fn note_own_gap(stream: &[u8; 16], reason: &'static str) {
    tracing::warn!(
        ev = "sync.gap",
        err_code = %ErrorCode::SyncCursorGap,
        err_kind = "permanent",
        retryable = false,
        result = "degraded",
        stream_h = hex_short(stream),
        reason,
        "relay cannot supply ops this device never received, and no snapshot covers them"
    );
}

/// What catching gapped streams up from their snapshot records came to in
/// one session (ADR-0068).
///
/// The relay reports a stream's gap again on every re-subscribe for as long as
/// it stands, and each report asks what it pins now. So a gap closes in one of
/// two ways, without waiting for the next session: a record this session has
/// not tried is pinned and applies, or the relay replays the stream without
/// reporting a gap ([`Self::replay_ended`]).
#[derive(Debug, Default)]
pub(crate) struct GapRecovery {
    /// Streams the latest record applied for. Another gap on one of them
    /// while the pin stands means the record's frontier is below what the
    /// relay still holds.
    applied: HashSet<[u8; 16]>,
    /// Streams whose record could not be applied yet; retried after any
    /// other record applies, and on the next gap the relay reports.
    deferred: HashSet<[u8; 16]>,
    /// The account's own streams that no record this session has tried
    /// catches up.
    failed: HashSet<[u8; 16]>,
    /// What this session last tried for each stream, own or shared.
    tried: TriedPins,
    /// Streams the relay reported a gap on, in a replay that has not ended.
    gapped: HashSet<[u8; 16]>,
    /// Whether this session already fetched the account's key bundle
    /// (ADR-0069). Once per session: the relay pins one, and asking again
    /// inside the session cannot produce another.
    pub(crate) key_bundle_tried: bool,
    /// The records this session did not publish over a pinned one.
    pub(crate) withheld: Withheld,
}

impl GapRecovery {
    /// The relay finished replaying `stream`. A replay it reported no gap in
    /// brought everything past this device's cursors, so whatever gap was open
    /// on the stream is closed: the ops came another way, such as a key that
    /// released ones already held.
    pub(crate) fn replay_ended(&mut self, shared: &SyncShared, stream: [u8; 16]) {
        if self.gapped.remove(&stream) {
            return;
        }
        shared.clear_needs_update(&stream);
        if self.deferred.remove(&stream) | self.failed.remove(&stream) {
            self.tried.remove(&stream);
            self.settle(shared, true);
        }
    }

    /// Take [`SyncState::Degraded`] back once no gap is open. `closed` is
    /// whether a gap has just closed. A gap the relay named no stream for
    /// never does.
    fn settle(&self, shared: &SyncShared, closed: bool) {
        if !self.deferred.is_empty() || shared.current_state() != SyncState::Degraded {
            return;
        }
        if self.failed.is_empty() {
            if closed && !shared.has_unnamed_gap() {
                shared.set_state(SyncState::CatchingUp);
            }
        } else if self.failed.iter().all(|s| shared.own_needs_update(s)) {
            // Also with nothing applied: a stream that was deferred until its
            // key came, and then turned out to be a newer build's.
            shared.clear_other_gaps();
        }
    }
}

/// Catch each stream in `gaps` up from its snapshot record, and re-subscribe
/// from the cursors the records set. Returns whether it did: every stream's
/// replay is then still to come, and what the session had caught up before
/// says nothing about it.
///
/// A stream that cannot be caught up latches [`SyncState::Degraded`]: the
/// device is missing ops and must not claim otherwise. A deferred one latches
/// it too, and the state goes back to catching up once every gap of the
/// session has closed ([`GapRecovery`]).
pub(crate) async fn recover_gaps<T: Transport + ?Sized>(
    core: &Core,
    shared: &SyncShared,
    transport: &mut T,
    gaps: &mut Vec<[u8; 16]>,
    recovery: &mut GapRecovery,
    pending_sends: &mut Vec<Outgoing>,
    subscribed: &mut HashSet<[u8; 16]>,
) -> bool {
    recovery.gapped.extend(gaps.iter());
    let mut own_applied = false;
    let mut resubscribe = false;
    while let Some(stream) = gaps.pop() {
        // A Stream the session reads through a share: the replica's gap,
        // caught up from the owner's record into the replica, and never one
        // that latches the account's own sync state.
        if let Some(granter) = shared.granter_of(&stream) {
            resubscribe |=
                recover_share_gap(core, shared, transport, granter, stream, recovery).await;
            continue;
        }
        let mut outcome = recover(core, transport, stream, &mut recovery.tried).await;
        if outcome == Recovery::Unchanged {
            if !recovery.applied.remove(&stream) {
                // Already reported and latched, and the relay pins nothing
                // else to try.
                if !shared.own_needs_update(&stream) {
                    shared.mark_degraded();
                }
                continue;
            }
            outcome = Recovery::Failed("below_snapshot");
        }
        recovery.applied.remove(&stream);
        recovery.deferred.remove(&stream);
        recovery.failed.remove(&stream);
        if outcome != Recovery::NeedsUpdate {
            shared.clear_needs_update(&stream);
        }
        match outcome {
            Recovery::Applied => {
                recovery.applied.insert(stream);
                own_applied = true;
                // What the record carried — keys, certs, streams — may be
                // what a deferred stream was waiting for.
                gaps.extend(recovery.deferred.drain());
            }
            Recovery::Deferred(reason) => {
                // The same record may apply once what it waits for is here.
                recovery.tried.remove(&stream);
                recovery.deferred.insert(stream);
                shared.mark_degraded();
                // A record sealed under a key this vault does not hold, on a
                // vault that holds the identity's unwrapping key: a device
                // restored from the recovery code, whose identity-addressed
                // envelopes the relay has trimmed. The account's key bundle
                // carries those keys (ADR-0069).
                if matches!(reason, "no_key" | "pending")
                    && !recovery.key_bundle_tried
                    && core.holds_identity_key()
                {
                    recovery.key_bundle_tried = true;
                    if let crate::key_bundle_sync::Recovery::Absorbed(n) =
                        crate::key_bundle_sync::recover(core, transport).await
                    {
                        if n > 0 {
                            gaps.extend(recovery.deferred.drain());
                        }
                    }
                }
            }
            Recovery::NeedsUpdate => {
                recovery.failed.insert(stream);
                note_own_gap(&stream, NEWER_BUILD);
                shared.mark_needs_update(stream, None);
            }
            Recovery::Failed(reason) => {
                recovery.failed.insert(stream);
                note_own_gap(&stream, reason);
                shared.mark_degraded();
            }
            Recovery::Unchanged => unreachable!("handled above"),
        }
    }
    recovery.settle(shared, own_applied);
    if !(own_applied || resubscribe) {
        return false;
    }
    // The ops past the record's frontier are still to come, so a session that
    // was `Live` when the gap was reported is not until they have.
    if own_applied && shared.current_state() == SyncState::Live {
        shared.set_state(SyncState::CatchingUp);
    }
    // Every stream, with the cursors the records raised. A record of the
    // vault-meta stream can name streams this device never subscribed to.
    if let Ok(entries) = core.sync_subscribe_entries() {
        subscribed.extend(entries.iter().map(|e| e.stream_id));
    }
    match encode_subscribe_all(core) {
        Ok(frame) => pending_sends.push(Outgoing::Frame(frame)),
        Err(()) => shared.mark_degraded(),
    }
    // The re-subscribe replays every stream from the start, and says again
    // which of them have a gap.
    recovery.gapped.clear();
    true
}

/// Catch the replica of `stream`, shared by `granter`, up from the owner's
/// record. Returns whether a record was applied, so the session has to
/// re-subscribe.
async fn recover_share_gap<T: Transport + ?Sized>(
    core: &Core,
    shared: &SyncShared,
    transport: &mut T,
    granter: [u8; 16],
    stream: [u8; 16],
    recovery: &mut GapRecovery,
) -> bool {
    let mut outcome = recover_shared(core, transport, granter, stream, &mut recovery.tried).await;
    if outcome == Recovery::Unchanged {
        if !recovery.applied.remove(&stream) {
            return false;
        }
        outcome = Recovery::Failed("below_snapshot");
    }
    recovery.applied.remove(&stream);
    if outcome != Recovery::NeedsUpdate {
        shared.clear_needs_update(&stream);
    }
    match outcome {
        Recovery::Applied => {
            recovery.applied.insert(stream);
            return true;
        }
        Recovery::Deferred(reason) => {
            recovery.tried.remove(&stream);
            note_gap(&stream, reason);
        }
        Recovery::Failed(reason) => note_gap(&stream, reason),
        Recovery::NeedsUpdate => {
            note_gap(&stream, NEWER_BUILD);
            shared.mark_needs_update(stream, Some(granter));
        }
        Recovery::Unchanged => unreachable!("handled above"),
    }
    false
}
