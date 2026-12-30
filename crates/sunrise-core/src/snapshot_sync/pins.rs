//! Publishing a stream's snapshot record, and repairing the pin of another
//! device's ([ADR-0084](../../../../docs/11-adr/0084-any-device-repairs-an-incomplete-snapshot-pin.md)).

use std::collections::{BTreeSet, HashMap};

use sunrise_sync::{SnapshotPinned, Transport, TransportError};

use super::{blob_id_of, upload, Publishable, Round};
use crate::blob_transfer::read_record_within;
use crate::bytes::hex_short;
use crate::core::{Core, CoreError, MetaRead, NoSeal, PinRead, PinReadiness};
use crate::engine::{covers, SnapshotRefusal};

/// Publish every snapshot record this replica should (see
/// [`Core::snapshots_to_publish`]), then repair the pins of other compactors
/// that are overdue ([`repair_overdue`]). Returns whether reading a pinned
/// record taught this vault anything: its cursors moved, so the session has to
/// re-subscribe.
///
/// `meta` is how much of the vault-meta stream this session has read. Failures
/// are logged and tried again on a later tick ([`Core::note_pin_failed`]).
/// Nothing is queued, because the record itself is the durable state and the
/// relay's pin is what says whether it arrived.
///
/// The session does nothing else until this returns, so all the streams
/// together wait out the relay's rate limit for as long as `round` does.
pub(crate) async fn publish<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    withheld: &mut Withheld,
    meta: MetaRead,
    round: &mut Round,
) -> bool {
    let Ok(due) = core.snapshots_to_publish() else {
        return false;
    };
    let mut pass = Pass {
        learned: false,
        round,
    };
    for own in due {
        let stream = own.stream;
        let replaced = replace_pin(
            core,
            transport,
            stream,
            Some(own),
            meta,
            withheld,
            &mut pass,
        );
        match replaced.await {
            Ok(PinEnd::Raced) => core.note_pin_failed(stream),
            Ok(_) => core.note_pin_reached(stream),
            Err(TransportError::Unsupported) => return pass.learned,
            Err(e) => note_failed(core, stream, &e),
        }
    }
    repair_overdue(core, transport, withheld, meta, &mut pass).await;
    pass.learned
}

/// What the streams of one pass share: [`publish`], or the repair of a relay
/// that was rolled back.
pub(crate) struct Pass<'a> {
    /// Whether a pinned record taught this vault anything.
    pub(super) learned: bool,
    /// The round it is of.
    pub(super) round: &'a mut Round,
}

/// Say that a record did not reach the relay, and wait before the next attempt.
pub(super) fn note_failed(core: &Core, stream: [u8; 16], e: &TransportError) {
    core.note_pin_failed(stream);
    tracing::warn!(
        ev = "sync.snapshot.publish_failed",
        err_code = "SYNC_NETWORK_UNAVAILABLE",
        err_kind = "transient",
        retryable = true,
        stream_h = hex_short(&stream),
        cause = %e,
        "a snapshot record did not reach the relay; it is tried again after a wait"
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
    pass: &mut Pass<'_>,
) {
    let Ok(streams) = core.pins_to_look_at(meta, withheld) else {
        return;
    };
    for stream in streams {
        let complete = |core: &Core, blob_id| core.pin_is_complete(stream, blob_id);
        let end = match pin_does(core, transport, stream, pass, complete).await {
            Ok(true) => {
                withheld.remove(&stream);
                Ok(PinEnd::Kept)
            }
            Ok(false) => repair_pin(core, transport, stream, meta, withheld, pass).await,
            Err(e) => Err(e),
        };
        match end {
            Ok(PinEnd::Pinned | PinEnd::Kept) => {
                let doubted = withheld.get(&stream).is_some_and(|h| h.doubt.is_some());
                core.note_pin_looked_at(stream, doubted);
            }
            Ok(PinEnd::Unsent) => {}
            Ok(PinEnd::Raced) => core.note_pin_failed(stream),
            Err(TransportError::Unsupported) => return,
            Err(e) => note_failed(core, stream, &e),
        }
    }
}

/// Whether the relay pins a record of `stream` that `does` what a caller wants
/// of it, by what the record claims: `does` answers `None` until this vault has
/// read that, which is then fetched. Whether it brings a device all this vault
/// has held for long ([`Core::pin_is_complete`]) is one such question, and
/// whether it brings what the relay lost ([`Core::pin_reaches`]) another.
///
/// One by a writer this vault refuses, or with a signature that is not its
/// writer's, never does, however far it says it reaches: [`repair_pin`] judges
/// what becomes of it.
///
/// In a stream with a fork the record can also hold what this vault lacks and
/// its frontier does not state, so it is joined ([`Core::join_pinned`]).
pub(super) async fn pin_does<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    stream: [u8; 16],
    pass: &mut Pass<'_>,
    does: impl Fn(&Core, [u8; 16]) -> Result<Option<bool>, CoreError>,
) -> Result<bool, TransportError> {
    let Some(pin) = transport.snapshot_latest(&stream).await? else {
        return Ok(false);
    };
    if let Some(it_does) = does(core, pin.blob_id).map_err(local)? {
        return Ok(it_does);
    }
    match read_record_within(transport, &pin.blob_id, None, &mut pass.round.patience).await? {
        Some(record) if blob_id_of(&record) == pin.blob_id => {
            if core
                .note_pin_claim(stream, pin.blob_id, &record)
                .map_err(local)?
            {
                let joined = match pass.round.reach(core, transport, stream, &record).await? {
                    Some(reach) => core.join_pinned(stream, &record, &reach).map_err(local)?,
                    None => None,
                };
                pass.learned |= joined.is_some_and(|fork| fork.raised);
            }
            let it_does = does(core, pin.blob_id).map_err(local)?;
            Ok(it_does.unwrap_or_default())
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
/// This asks no question about whether the pin needs it, and keeps no count of
/// how often it is called. A caller comes with the evidence, and paces itself:
/// [`repair_overdue`] from what the compactor has acknowledged. It does ask
/// whether this vault could publish a record at all, before it writes one or
/// makes a request.
pub(crate) async fn repair_pin<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    stream: [u8; 16],
    meta: MetaRead,
    withheld: &mut Withheld,
    pass: &mut Pass<'_>,
) -> Result<PinEnd, TransportError> {
    match core.can_seal(stream).map_err(local)? {
        Some(NoSeal::Unsent) => Ok(PinEnd::Unsent),
        Some(NoSeal::Unstated) => Ok(PinEnd::Kept),
        None => replace_pin(core, transport, stream, None, meta, withheld, pass).await,
    }
}

/// How an attempt to replace a pin ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PinEnd {
    /// The relay pins this device's record, which covers the one before it.
    Pinned,
    /// The pin stays until something this vault waits for has come, or because
    /// this vault can add nothing to it.
    Kept,
    /// Not yet: the relay lacks an op of this device's that the record would
    /// cover. That is seen here, so asking again costs no request.
    Unsent,
    /// Not this time: other devices kept pinning. That cost uploads, so it is
    /// waited out like a failure.
    Raced,
}

/// A record a session kept back, because the relay pins one it could not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Held {
    /// This replica's record, and the pinned one it does not cover. Neither
    /// changes under its id. A repair has written no record yet, and has zeros.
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

/// How often [`replace_pin`] starts over because the pin changed under it.
const PIN_ROUNDS: u32 = 3;

/// Make `own`, or with `None` a record of all this vault holds, `stream`'s
/// pinned record, without losing what the one it replaces holds. Sets
/// [`Pass::learned`] when that one was applied here. `None` is a repair ([`repair_pin`]).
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
/// - one of another history than this vault's has its state joined
///   ([`crate::engine::ForkJoined`]), and the record published carries both
///   sides. Where it holds an op this vault cannot, a repair leaves it alone:
///   it would add to one side by taking from the other. The compactor goes on,
///   since otherwise nobody would write the stream's record again;
/// - one refused for another reason that can never become untrue is replaced;
/// - one refused for what an op of the vault-meta stream can overturn, such as
///   its writer's revocation, stays until this vault has read that stream and a
///   second look agrees ([`Doubt::settled`]). Then it is replaced;
/// - one that may be read later stays, and is read again once something it may
///   wait for has changed ([`PinReadiness`]).
///
/// A record is written only once nothing stands in the way of its upload.
async fn replace_pin<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    stream: [u8; 16],
    mut own: Option<Publishable>,
    meta: MetaRead,
    withheld: &mut Withheld,
    pass: &mut Pass<'_>,
) -> Result<PinEnd, TransportError> {
    let repairs = own.is_none();
    let own_id = own.as_ref().map_or([0; 16], |own| own.blob_id);
    // The pin that `own`, or the record written in its place, covers.
    let mut covered = None;
    let mut forks = BTreeSet::new();
    for _ in 0..PIN_ROUNDS {
        let pin = transport.snapshot_latest(&stream).await?.map(|p| p.blob_id);
        if let Some(own) = own.as_ref().filter(|own| pin == Some(own.blob_id)) {
            core.note_snapshot_published(stream, own.blob_id);
            return Ok(PinEnd::Pinned);
        }
        let readiness = core.pin_readiness(meta).map_err(local)?;
        let hold = |withheld: &mut Withheld, pinned, reason, doubt| {
            let held = Held {
                own: own_id,
                pinned,
                readiness,
                doubt,
            };
            withheld.insert(stream, held);
            note_withheld(&stream, &pinned, reason, doubt, readiness.meta);
            Ok(PinEnd::Kept)
        };
        if let Some(pinned) = pin.filter(|p| covered != Some(*p)) {
            let before = withheld.get(&stream).filter(|h| h.pinned == pinned);
            if before.is_some_and(|h| {
                h.own == own_id
                    && h.readiness == readiness
                    && !h.doubt.is_some_and(|d| d.settled(readiness.meta))
            }) {
                return Ok(PinEnd::Kept);
            }
            let doubted_before = before.is_some_and(|h| h.doubt.is_some());
            match weigh(core, transport, stream, own.as_ref(), &pinned, pass.round).await? {
                Weighed::Replace => {}
                Weighed::Moved => continue,
                Weighed::Read(read) => match read {
                    PinRead::Applied | PinRead::Held => {
                        pass.learned |= read == PinRead::Applied;
                        own = None;
                    }
                    PinRead::Joined(fork) => {
                        pass.learned |= fork.raised;
                        core.note_pin_forked(stream, &fork.forks);
                        note_forked(&stream, &pinned, fork.whole);
                        if repairs && !fork.whole {
                            return hold(
                                withheld,
                                pinned,
                                SnapshotRefusal::OtherHistory.reason(),
                                None,
                            );
                        }
                        forks.extend(fork.forks);
                        own = None;
                    }
                    PinRead::Refused(kind) => note_refused(&stream, &pinned, kind),
                    PinRead::Doubted { kind, read } => {
                        let doubt = Doubt { read };
                        if !(doubted_before && doubt.settled(readiness.meta)) {
                            return hold(withheld, pinned, kind.reason(), Some(doubt));
                        }
                        note_refused(&stream, &pinned, kind);
                    }
                    PinRead::NotYet(reason) => return hold(withheld, pinned, reason, None),
                },
            }
            covered = Some(pinned);
        }
        let record = match own.take() {
            Some(own) => own,
            None => match core.seal_snapshot(stream).map_err(local)? {
                Ok(record) => record,
                // This vault's own unsent op is in it: the tick after the relay
                // has that op publishes it.
                Err(NoSeal::Unsent) => return Ok(PinEnd::Unsent),
                Err(NoSeal::Unstated) => {
                    return covered.map_or(Ok(PinEnd::Kept), |pinned| {
                        hold(withheld, pinned, "gap", None)
                    })
                }
            },
        };
        let own = own.insert(record);
        if put(transport, own, pin.as_ref(), pass.round).await? {
            withheld.remove(&stream);
            core.note_snapshot_published(stream, own.blob_id);
            core.note_fork_added(stream, &forks, repairs);
            return Ok(PinEnd::Pinned);
        }
    }
    Ok(PinEnd::Raced)
}

/// Upload `own` and pin it in place of `pin`. Returns `false` where another
/// device pinned first: its record is weighed like any other.
async fn put<T: Transport + ?Sized>(
    transport: &mut T,
    own: &Publishable,
    pin: Option<&[u8; 16]>,
    round: &mut Round,
) -> Result<bool, TransportError> {
    let committed = upload(transport, &own.stream, &own.record, &mut round.patience).await?;
    // A relay that knows no `replaces` pins whatever it is sent, so the
    // upload is not left between the comparison and the pin.
    let now = transport.snapshot_latest(&own.stream).await?;
    if now.map(|p| p.blob_id).as_ref() != pin {
        return Ok(false);
    }
    match transport.snapshot_pin(&own.stream, &committed, pin).await? {
        SnapshotPinned::Superseded => return Ok(false),
        SnapshotPinned::Pinned => {}
    }
    tracing::info!(
        ev = "sync.snapshot.published",
        stream_h = hex_short(&own.stream),
        blob_h = hex_short(&own.blob_id),
        n_bytes = own.record.len() as u64,
        "this stream's snapshot record is pinned on the relay for devices that need it"
    );
    Ok(true)
}

/// What a pinned record means for the one that would replace it.
enum Weighed {
    /// It holds nothing the other lacks, or nothing at all.
    Replace,
    /// It states more than the other does, or otherwise, and was read.
    Read(PinRead),
    /// It is not the pin any more.
    Moved,
}

/// Fetch the record the relay pins as `pinned`, and read it if `own`, or with
/// `None` this vault, does not hold all it states. One that states no more can
/// still hold more, where its writer added its side of a fork, and is joined
/// ([`Core::join_pinned`]).
async fn weigh<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    stream: [u8; 16],
    own: Option<&Publishable>,
    pinned: &[u8; 16],
    round: &mut Round,
) -> Result<Weighed, TransportError> {
    // Twice, so that one damaged transfer does not cost the record.
    for _ in 0..2 {
        match read_record_within(transport, pinned, None, &mut round.patience).await? {
            Some(record) if blob_id_of(&record) == *pinned => {
                let covered = own.is_none_or(|own| covers(&own.record, &record))
                    && core.holds_all_of(stream, &record).map_err(local)?;
                let Some(reach) = round.reach(core, transport, stream, &record).await? else {
                    return Ok(Weighed::Read(PinRead::NotYet("heads")));
                };
                if !covered {
                    let read = core.read_pinned_snapshot(&record, &reach).map_err(local)?;
                    return Ok(Weighed::Read(read));
                }
                let joined = core.join_pinned(stream, &record, &reach).map_err(local)?;
                return Ok(if joined.is_some_and(|fork| fork.grew) {
                    Weighed::Read(PinRead::Held)
                } else {
                    Weighed::Replace
                });
            }
            Some(_) => {}
            None => break,
        }
    }
    // Its pin stands over a blob that is gone, or is not the one it names: it
    // helps no device.
    let now = transport.snapshot_latest(&stream).await?;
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

/// Say that a pin is of another history than this vault's. `whole` is whether
/// all it holds was joined here.
fn note_forked(stream: &[u8; 16], pinned: &[u8; 16], whole: bool) {
    tracing::warn!(
        ev = "sync.snapshot.forked",
        stream_h = hex_short(stream),
        blob_h = hex_short(pinned),
        result = if whole { "joined" } else { "joined_in_part" },
        "a device of this account wrote two histories, and the relay's snapshot record has the one this device lacks"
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

/// A failure of this vault's own while it published: a later tick tries again.
fn local(e: impl std::fmt::Display) -> TransportError {
    TransportError::Protocol(e.to_string())
}
