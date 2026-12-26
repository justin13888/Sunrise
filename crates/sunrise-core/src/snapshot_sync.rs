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
//!   the 4 MiB frame cap past a few thousand tasks. A pinned record that states
//!   more than its own is applied first ([`replace_pin`]).
//! - **Repair.** A device that is not the compactor does the same for a pin
//!   that has lacked ops it holds for days ([`repair_overdue`], ADR-0084).
//!   [`repair_pin`] is that repair for one stream, for a caller with evidence
//!   of its own.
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

use sunrise_error::ErrorCode;
use sunrise_sync::{SnapshotPin, SnapshotPinned, SyncState, Transport, TransportError};

use crate::bytes::hex_short;
use crate::core::{Core, CoreError, MetaRead, PinRead, PinReadiness};
use crate::engine::{
    covers, EngineError, RevisedBy, SnapshotApplied, SnapshotRefusal, META_STREAM,
};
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
/// [`Core::snapshots_to_publish`]), then repair the pins of other compactors
/// that are overdue ([`repair_overdue`]). Returns whether reading a pinned
/// record taught this vault anything: its cursors moved, so the session has to
/// re-subscribe.
///
/// `meta` is how much of the vault-meta stream this session has read. Failures
/// are logged and left for the next tick, which asks again: nothing is queued,
/// because the record itself is the durable state and the relay's pin is what
/// says whether it arrived.
pub(crate) async fn publish<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    withheld: &mut Withheld,
    meta: MetaRead,
) -> bool {
    let Ok(due) = core.snapshots_to_publish() else {
        return false;
    };
    let mut learned = false;
    for own in due {
        let stream = own.stream;
        let outcome = replace_pin(core, transport, own, meta, withheld, &mut learned).await;
        match outcome {
            Ok(_) => {}
            Err(TransportError::Unsupported) => return learned,
            Err(e) => note_failed(&stream, &e),
        }
    }
    repair_overdue(core, transport, withheld, meta, &mut learned).await;
    learned
}

/// Say that a record did not reach the relay.
fn note_failed(stream: &[u8; 16], e: &TransportError) {
    tracing::warn!(
        ev = "sync.snapshot.publish_failed",
        err_code = "SYNC_NETWORK_UNAVAILABLE",
        err_kind = "transient",
        retryable = true,
        stream_h = hex_short(stream),
        cause = %e,
        "a snapshot record did not reach the relay; the next tick tries again"
    );
}

/// Repair each pin another device should have kept complete, and that has
/// lacked ops this vault holds for
/// [`crate::engine::CompactionPolicy::repair_after_ms`] (ADR-0084).
///
/// What the compactor has acknowledged is compared first, so a stream it is
/// up to date on costs no request, and one it is behind on costs one a day
/// ([`Core::pins_to_look_at`]). The pinned record is fetched only where this
/// process has not compared it yet.
async fn repair_overdue<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    withheld: &mut Withheld,
    meta: MetaRead,
    learned: &mut bool,
) {
    let Ok(streams) = core.pins_to_look_at(meta, withheld) else {
        return;
    };
    for stream in streams {
        let settled = match is_complete(core, transport, stream).await {
            Ok(true) => {
                withheld.remove(&stream);
                Ok(true)
            }
            Ok(false) => repair_pin(core, transport, stream, meta, withheld, learned)
                .await
                .map(|end| end != PinEnd::Later),
            Err(e) => Err(e),
        };
        match settled {
            Ok(true) => core.note_pin_looked_at(stream),
            Ok(false) => {}
            Err(TransportError::Unsupported) => return,
            Err(e) => note_failed(&stream, &e),
        }
    }
}

/// Whether the relay pins a record of `stream` that reaches all this vault has
/// held for long ([`Core::pin_is_complete`]).
async fn is_complete<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    stream: [u8; 16],
) -> Result<bool, TransportError> {
    let Some(pin) = transport.snapshot_latest(&stream).await? else {
        return Ok(false);
    };
    if let Some(complete) = core.pin_is_complete(stream, pin.blob_id).map_err(local)? {
        return Ok(complete);
    }
    match transport.blob_fetch(&pin.blob_id).await? {
        Some(record) if blob_id_of(&record) == pin.blob_id => {
            core.note_pin_reach(stream, pin.blob_id, &record);
            let complete = core.pin_is_complete(stream, pin.blob_id).map_err(local)?;
            Ok(complete.unwrap_or_default())
        }
        // Gone, damaged, or not what the pin names: [`weigh`] reads it again.
        _ => Ok(false),
    }
}

/// Make the relay's pin of `stream` cover everything this vault holds, whoever
/// the stream's compactor is and however fresh the pin: the pinned record is
/// read, and one that covers both replaces it ([`replace_pin`]). Where that
/// record can only be read later it stays, and `withheld` says so.
///
/// This asks no question about whether the pin needs it. A caller comes with
/// the evidence: [`repair_overdue`] from what the compactor has acknowledged.
pub(crate) async fn repair_pin<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    stream: [u8; 16],
    meta: MetaRead,
    withheld: &mut Withheld,
    learned: &mut bool,
) -> Result<PinEnd, TransportError> {
    let Some(own) = core.rewrite_snapshot(stream).map_err(local)? else {
        return Ok(PinEnd::Kept);
    };
    if core.covers_unsent(&own).map_err(local)? {
        return Ok(PinEnd::Later);
    }
    replace_pin(core, transport, own, meta, withheld, learned).await
}

/// How an attempt to replace a pin ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PinEnd {
    /// The relay pins this device's record, which covers the one before it.
    Pinned,
    /// The pin stays until something this vault waits for has come.
    Kept,
    /// Not yet: the relay lacks an op the record covers, or pins kept changing.
    /// The next tick goes on.
    Later,
}

/// A record a session kept back, because the relay pins one it could not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Held {
    /// This replica's record, and the pinned one it does not cover. Neither
    /// changes under its id.
    own: [u8; 16],
    pinned: [u8; 16],
    /// What this vault held when it last read the pin. The same pair is
    /// fetched again only once that has changed.
    readiness: PinReadiness,
    /// The refusal the vault-meta stream could still overturn, where that is
    /// why the pin was kept.
    doubt: Option<Doubt>,
}

/// A pin refused for a reason an op of the vault-meta stream can make untrue
/// ([`PinRead::Doubted`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Doubt {
    /// [`PinRead::Doubted::read`].
    read: bool,
}

impl Doubt {
    /// Whether nothing that could overturn the refusal is still to come, for a
    /// vault that has read `meta` of the vault-meta stream.
    ///
    /// With a gap on that stream something may be, in a record another device
    /// pins, so a record of any other stream waits for the gap to close. The
    /// vault-meta stream's own record cannot wait for that, since it is what
    /// would close it: once the ops it carries have been read, waiting for
    /// longer brings nothing.
    fn settled(self, meta: MetaRead) -> bool {
        match meta {
            MetaRead::Behind | MetaRead::Unread => false,
            MetaRead::Gapped => self.read,
            MetaRead::Whole => true,
        }
    }
}

impl Held {
    /// Whether what this vault holds, `now`, may give the pin another end than
    /// it had: something it may wait for has come, or a second look at a
    /// refusal is allowed.
    pub(crate) fn is_due(&self, now: PinReadiness) -> bool {
        now.has_moved_since(self.readiness) || self.doubt.is_some_and(|d| d.settled(now.meta))
    }
}

/// The records a session kept back, by stream.
pub(crate) type Withheld = HashMap<[u8; 16], Held>;

/// How often [`replace_pin`] starts over because the pin changed under it. The
/// next tick goes on from there.
const PIN_ROUNDS: u32 = 3;

/// Make `own` its stream's pinned record, without losing what the one it
/// replaces holds. Sets `learned` when that one was applied here.
///
/// A device back from an absence elects itself compactor again if its id is the
/// least, and writes a record on its first tick, which can come before it has
/// read what it missed. The relay deletes the blob a new pin replaces, so
/// pinning that record would destroy the only copy of ops the relay no longer
/// keeps, for this device and for every other behind it (#1530). So a pin `own`
/// does not cover is read first:
///
/// - one this vault can apply, or holds already, is applied, and the record
///   published is a new one that covers both;
/// - one refused for a reason that can never become untrue is replaced;
/// - one refused for what an op of the vault-meta stream can overturn, such as
///   its writer's revocation, stays until this vault has read that stream and a
///   second look agrees ([`Doubt::settled`]). Then it is replaced;
/// - one that may be read later stays, and is read again once something it may
///   wait for has changed ([`PinReadiness`]).
///
/// It does not ask who the stream's compactor is: [`repair_pin`] comes here for
/// a device that is not.
async fn replace_pin<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    mut own: Publishable,
    meta: MetaRead,
    withheld: &mut Withheld,
    learned: &mut bool,
) -> Result<PinEnd, TransportError> {
    let stream = own.stream;
    // The pin `own` was written again to cover.
    let mut covered = None;
    for _ in 0..PIN_ROUNDS {
        let pin = transport.snapshot_latest(&stream).await?.map(|p| p.blob_id);
        if pin == Some(own.blob_id) {
            core.note_snapshot_published(stream, own.blob_id);
            return Ok(PinEnd::Pinned);
        }
        if let Some(pinned) = pin.filter(|p| covered != Some(*p)) {
            let readiness = core.pin_readiness(meta).map_err(local)?;
            let before = withheld.get(&stream).filter(|h| h.pinned == pinned);
            if before.is_some_and(|h| {
                h.own == own.blob_id
                    && h.readiness == readiness
                    && !h.doubt.is_some_and(|d| d.settled(readiness.meta))
            }) {
                return Ok(PinEnd::Kept);
            }
            let doubted_before = before.is_some_and(|h| h.doubt.is_some());
            match weigh(core, transport, &own, &pinned).await? {
                Weighed::Replace => {}
                Weighed::Moved => continue,
                Weighed::Read(read) => {
                    let mut hold = |reason, doubt| {
                        withheld.insert(
                            stream,
                            Held {
                                own: own.blob_id,
                                pinned,
                                readiness,
                                doubt,
                            },
                        );
                        note_withheld(&stream, &pinned, reason, doubt, readiness.meta);
                    };
                    match read {
                        PinRead::Applied | PinRead::Held => {
                            *learned |= read == PinRead::Applied;
                            let Some(both) = core.rewrite_snapshot(stream).map_err(local)? else {
                                hold("gap", None);
                                return Ok(PinEnd::Kept);
                            };
                            // This vault's own unsent op is in it: the tick
                            // after the relay has that op publishes it.
                            if core.covers_unsent(&both).map_err(local)? {
                                return Ok(PinEnd::Later);
                            }
                            own = both;
                            covered = Some(pinned);
                            continue;
                        }
                        PinRead::Refused(kind) => note_refused(&stream, &pinned, kind),
                        PinRead::Doubted { kind, read } => {
                            let doubt = Doubt { read };
                            if !(doubted_before && doubt.settled(readiness.meta)) {
                                hold(kind.reason(), Some(doubt));
                                return Ok(PinEnd::Kept);
                            }
                            note_refused(&stream, &pinned, kind);
                        }
                        PinRead::NotYet(reason) => {
                            hold(reason, None);
                            return Ok(PinEnd::Kept);
                        }
                    }
                }
            }
        }
        let committed = upload(transport, &stream, &own.record).await?;
        // A relay that knows no `replaces` pins whatever it is sent, so the
        // upload is not left between the comparison and the pin.
        if transport.snapshot_latest(&stream).await?.map(|p| p.blob_id) != pin {
            continue;
        }
        match transport
            .snapshot_pin(&stream, &committed, pin.as_ref())
            .await?
        {
            SnapshotPinned::Pinned => {
                withheld.remove(&stream);
                core.note_snapshot_published(stream, own.blob_id);
                tracing::info!(
                    ev = "sync.snapshot.published",
                    stream_h = hex_short(&stream),
                    blob_h = hex_short(&own.blob_id),
                    n_bytes = own.record.len() as u64,
                    "this stream's snapshot record is pinned on the relay for devices that need it"
                );
                return Ok(PinEnd::Pinned);
            }
            // Another device pinned first: its record is weighed like any other.
            SnapshotPinned::Superseded => {}
        }
    }
    Ok(PinEnd::Later)
}

/// What a pinned record means for the one that would replace it.
enum Weighed {
    /// It holds nothing the other lacks, or nothing at all.
    Replace,
    /// It states more than the other does, and was read.
    Read(PinRead),
    /// It is not the pin any more.
    Moved,
}

/// Fetch the record the relay pins as `pinned`, and read it if `own` does not
/// cover it.
async fn weigh<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    own: &Publishable,
    pinned: &[u8; 16],
) -> Result<Weighed, TransportError> {
    // Twice, so that one damaged transfer does not cost the record.
    for _ in 0..2 {
        match transport.blob_fetch(pinned).await? {
            Some(record) if blob_id_of(&record) == *pinned => {
                return if covers(&own.record, &record) {
                    Ok(Weighed::Replace)
                } else {
                    core.read_pinned_snapshot(&record)
                        .map(Weighed::Read)
                        .map_err(local)
                };
            }
            Some(_) => {}
            None => break,
        }
    }
    // Its pin stands over a blob that is gone, or is not the one it names: it
    // helps no device.
    let now = transport.snapshot_latest(&own.stream).await?;
    if now.is_some_and(|p| p.blob_id == *pinned) {
        Ok(Weighed::Replace)
    } else {
        Ok(Weighed::Moved)
    }
}

/// Say that a pin was kept. An unread op of the vault-meta stream can keep a
/// refused one for good, and then only the user can end it, so that is a
/// warning of its own.
fn note_withheld(
    stream: &[u8; 16],
    pinned: &[u8; 16],
    reason: &'static str,
    doubt: Option<Doubt>,
    meta: MetaRead,
) {
    if doubt.is_some() && meta == MetaRead::Unread {
        tracing::warn!(
            ev = "sync.snapshot.blocked",
            stream_h = hex_short(stream),
            blob_h = hex_short(pinned),
            reason,
            "a refused snapshot record stays pinned for as long as an op of the vault-meta stream is unread"
        );
        return;
    }
    tracing::info!(
        ev = "sync.snapshot.withheld",
        stream_h = hex_short(stream),
        blob_h = hex_short(pinned),
        reason,
        "the relay pins a snapshot record this device's cannot replace yet, so it stays"
    );
}

/// Say that a pin was refused, and is about to be replaced.
fn note_refused(stream: &[u8; 16], pinned: &[u8; 16], kind: SnapshotRefusal) {
    tracing::warn!(
        ev = "sync.snapshot.replaced_refused",
        stream_h = hex_short(stream),
        blob_h = hex_short(pinned),
        reason = kind.reason(),
        "the relay pins a snapshot record this device refuses; replacing it"
    );
}

/// A failure of this vault's own while it published: the next tick tries again.
fn local(e: impl std::fmt::Display) -> TransportError {
    TransportError::Protocol(e.to_string())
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
    /// Not now, but it may work later: the record needs a key, a cert or a
    /// withdrawal that another stream's catch-up brings, or the relay could not
    /// be reached.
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
        Err(CoreError::Engine(EngineError::SnapshotRefused { kind, .. }))
            if kind.revised_by() != RevisedBy::Nothing =>
        {
            Recovery::Deferred(kind.reason())
        }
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
/// one session (ADR-0068), and what follows from having caught up.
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
    /// Whether an op of the vault-meta stream was refused for something that
    /// may still come ([`Core::may_apply_later`]), since the relay last
    /// finished replaying the stream, and in the replay before that. It is not
    /// in the log, and the relay sends it again with every replay until it
    /// applies.
    meta_unread: [bool; 2],
    /// Whether this session already fetched the account's key bundle
    /// (ADR-0069). Once per session: the relay pins one, and asking again
    /// inside the session cannot produce another.
    pub(crate) key_bundle_tried: bool,
    /// Whether routines were generated from since this session caught up.
    pub(crate) generated: bool,
    /// The records this session did not publish over a pinned one.
    pub(crate) withheld: Withheld,
}

impl GapRecovery {
    /// How much of the vault-meta stream the session has read, `replayed`
    /// being whether the relay has finished replaying it. A gap the relay
    /// named no stream for may be on this one.
    pub(crate) fn meta_read(&self, shared: &SyncShared, replayed: bool) -> MetaRead {
        let gapped = shared.has_unnamed_gap()
            || [&self.gapped, &self.deferred, &self.failed]
                .iter()
                .any(|open| open.contains(&META_STREAM));
        if !replayed {
            MetaRead::Behind
        } else if self.meta_unread != [false; 2] {
            MetaRead::Unread
        } else if gapped {
            MetaRead::Gapped
        } else {
            MetaRead::Whole
        }
    }

    /// The receive path refused `envelope`, an op of `stream`, with `e`.
    pub(crate) fn op_refused(
        &mut self,
        core: &Core,
        stream: &[u8; 16],
        envelope: &[u8],
        e: &CoreError,
    ) {
        if *stream == META_STREAM && core.may_apply_later(envelope, e) {
            self.meta_unread[0] = true;
        }
    }

    /// Every stream is about to be asked for again: each replay starts over,
    /// and says again whether it has a gap.
    pub(crate) fn resubscribed(&mut self) {
        self.gapped.clear();
    }

    /// The relay finished replaying `stream`. A replay it reported no gap in
    /// brought everything past this device's cursors, so whatever gap was open
    /// on the stream is closed: the ops came another way, such as a key that
    /// released ones already held.
    pub(crate) fn replay_ended(&mut self, shared: &SyncShared, stream: [u8; 16]) {
        if stream == META_STREAM {
            self.meta_unread = [false, self.meta_unread[0]];
        }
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
                // carries those keys (ADR-0069). A refused record of the
                // vault-meta stream can need one too, for the ops it carries
                // to be read.
                let lacks_key = match reason {
                    "no_key" | "wrong_key" | "pending" => true,
                    "revoked_writer" | "unverified" => stream == META_STREAM,
                    _ => false,
                };
                if lacks_key && !recovery.key_bundle_tried && core.holds_identity_key() {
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
    match encode_subscribe_all(core, subscribed) {
        Ok(frame) => pending_sends.push(Outgoing::Frame(frame)),
        Err(()) => shared.mark_degraded(),
    }
    recovery.resubscribed();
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
