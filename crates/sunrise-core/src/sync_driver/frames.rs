//! The session's handshake and subscription frames, and the queue of frames
//! the pump owes the transport.

use std::collections::HashSet;

use crate::bytes::hex_short;
use crate::core::{Core, SharedSubscription};
use crate::events::DomainEvent;
use sunrise_cbor::version::{CRYPTO_SUITE_V, DOC_SCHEMA_FLOOR, DOC_SCHEMA_V, WIRE_PROTO_V};
use sunrise_id::EntityKind;
use sunrise_wire_protocol::{
    encode_frame, Capability, CapabilityBits, FrameFlags, Hello, HelloAck, MsgKind, SubscribeEntry,
    SubscribePayload, REQUIRED_CLIENT_BITS, REQUIRED_SERVER_BITS,
};

/// One frame the pump owes the transport, in the order it was queued.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outgoing {
    /// A frame sent as it is.
    Frame(Vec<u8>),
    /// An in-flight batch's frame, named by its `batch_id`. Sending it arms
    /// the batch's [`Due`](super::schedule::Due) deadline from the moment the
    /// send returns.
    Batch(u64),
}

pub(super) fn build_hello(app: &str) -> Hello {
    let (client_app_v, client_platform) = match app.split_once('+') {
        Some((v, p)) => (v.to_string(), p.to_string()),
        None => (app.to_string(), std::env::consts::OS.to_string()),
    };
    Hello {
        client_app_v,
        client_platform,
        wire_proto_supported: vec![u32::from(WIRE_PROTO_V)],
        // The floor is what this build can READ; DOC_SCHEMA_V is what it
        // WRITES. Advertising the same number for both would tell a peer we
        // cannot read our own predecessor, which is exactly the forward
        // compatibility the split exists to keep.
        doc_schema_min: u32::from(DOC_SCHEMA_FLOOR),
        doc_schema_max: u32::from(DOC_SCHEMA_V),
        crypto_suite_supported: vec![u32::from(CRYPTO_SUITE_V)],
        // The optional bit rides alongside the required ones. `HelloAck`
        // carries the AND of the two sides, so asking is how we find out
        // whether the relay can take an in-band refresh at all.
        capabilities: REQUIRED_CLIENT_BITS.0
            | REQUIRED_SERVER_BITS.0
            | CapabilityBits::EMPTY.with(Capability::SrvTokenRefresh).0,
        trace: String::new(),
    }
}

/// The relay's `HelloAck`, or `None` for one this build cannot read.
///
/// The relay chose these bytes, so they are read under the framing bound
/// (`sunrise_cbor::MAX_VALUE_DEPTH`): the ack is one map of scalars, and a
/// field a newer relay adds is held to the same eight levels, the map
/// included.
pub(super) fn decode_hello_ack(payload: &[u8]) -> Option<HelloAck> {
    sunrise_cbor::decode_bounded(&mut &payload[..], sunrise_cbor::MAX_VALUE_DEPTH).ok()
}

pub(super) fn encode_hello(h: &Hello) -> Result<Vec<u8>, ()> {
    let mut buf = Vec::new();
    ciborium::ser::into_writer(h, &mut buf).map_err(|_| ())?;
    Ok(buf)
}

/// A `Subscribe` covering every known stream with its current cursors — the
/// anti-entropy resync frame.
///
/// Identical in shape to the one the handshake sends, and safe to repeat: the
/// relay replaces the session's stream set with the one named here, and
/// replays only what the cursors do not already cover.
///
/// `subscribed` becomes the set it names. A stream the vault no longer lists,
/// such as an empty one deleted since, leaves both at once: the relay will say
/// nothing more of it, so a session still waiting for its `CaughtUp` would wait
/// for good.
pub(crate) fn encode_subscribe_all(
    core: &Core,
    subscribed: &mut HashSet<[u8; 16]>,
) -> Result<Vec<u8>, ()> {
    let set = SubscribeSet::of(core, &HashSet::new())?;
    let frame = set.encode_recorded(core)?;
    *subscribed = set.own.iter().map(|e| e.stream_id).collect();
    Ok(frame)
}

/// A `Subscribe` for the whole of `subscribed`: every stream the vault knows,
/// with its cursors, and any stream the session took on that the vault does
/// not list yet, from the start.
///
/// Sent when a session takes on a stream mid-session, and never naming that
/// stream alone. `POST /sync/subscribe` **replaces** the session's stream set
/// (`docs/05-sync/wire-protocol.md`, "Replaces the session's stream set"), and
/// the SSE transport drops the events it had buffered when the set changes. A
/// `Subscribe` naming only the new stream therefore unsubscribed every other
/// one: their `CaughtUp` never came, so `maybe_live` held the session in
/// `CatchingUp` until the resync tick re-subscribed them all, 30 s later, and
/// a peer's live ops on them went undelivered for as long (#1005).
pub(super) fn encode_subscribe_session(
    core: &Core,
    subscribed: &HashSet<[u8; 16]>,
) -> Result<Vec<u8>, ()> {
    SubscribeSet::of(core, subscribed)?.encode_recorded(core)
}

/// What one `Subscribe` names: the account's own streams, and beside them
/// every held share a session reads through its relay grant (#1341).
pub(crate) struct SubscribeSet {
    /// Every stream the vault knows, with its cursors, then any stream the
    /// session took on that the vault does not list yet, from the start.
    pub(crate) own: Vec<SubscribeEntry>,
    /// The held shares, each naming its grant, none of them with an id in
    /// `own` and no two with one id.
    pub(crate) shares: Vec<SharedSubscription>,
}

impl SubscribeSet {
    /// The set for a session that has taken on `subscribed`.
    ///
    /// A share whose Stream id is one of the account's own is left out, and
    /// so is a second share of an id already named: the relay refuses a set
    /// naming a granted stream's id twice, and its frames would not say
    /// which of the two they were. Each is said once per driver
    /// (`sync.share.skipped`).
    pub(crate) fn of(core: &Core, subscribed: &HashSet<[u8; 16]>) -> Result<Self, ()> {
        let mut own = core.sync_subscribe_entries().map_err(|_| ())?;
        let listed: HashSet<[u8; 16]> = own.iter().map(|e| e.stream_id).collect();
        let mut unlisted: Vec<[u8; 16]> = subscribed
            .iter()
            .filter(|s| !listed.contains(*s))
            .copied()
            .collect();
        unlisted.sort_unstable();
        own.extend(unlisted.into_iter().map(|stream_id| SubscribeEntry {
            grant: None,
            cursors: Vec::new(),
            stream_id,
        }));
        let mut named: HashSet<[u8; 16]> = own.iter().map(|e| e.stream_id).collect();
        let mut shares = Vec::new();
        for share in core.sync_shared_subscriptions().map_err(|_| ())? {
            let stream = share.entry.stream_id;
            if !named.insert(stream) {
                if core
                    .sync_live()
                    .first_collision(share.granter_identity_id, stream)
                {
                    tracing::warn!(
                        ev = "sync.share.skipped",
                        stream_h = hex_short(&stream),
                        "a Stream shared with this account has the id of one this session already reads, so sync does not read the share"
                    );
                }
                continue;
            }
            shares.push(share);
        }
        Ok(Self { own, shares })
    }

    /// A `Subscribe` naming the own streams and `shares`.
    pub(crate) fn encode_with(&self, shares: &[SharedSubscription]) -> Result<Vec<u8>, ()> {
        let streams = self
            .own
            .iter()
            .cloned()
            .chain(shares.iter().map(|s| s.entry.clone()))
            .collect();
        let bytes = SubscribePayload { streams }.encode().map_err(|_| ())?;
        encode_frame(MsgKind::Subscribe, FrameFlags::EMPTY, &bytes).map_err(|_| ())
    }

    /// The whole set's `Subscribe`, recording its shares as the ones the
    /// session reads: a frame on one of their ids is applied in the share's
    /// replica from now on.
    pub(crate) fn encode_recorded(&self, core: &Core) -> Result<Vec<u8>, ()> {
        let frame = self.encode_with(&self.shares)?;
        record_granted(core, &self.shares);
        Ok(frame)
    }
}

/// Record `shares` as the ones the relay now serves the session.
pub(crate) fn record_granted(core: &Core, shares: &[SharedSubscription]) {
    core.sync_live().set_granted(
        shares
            .iter()
            .map(|s| (s.entry.stream_id, s.granter_identity_id)),
    );
}

/// Queue a `Subscribe` when a delivery just taught this device about a Stream,
/// so that Stream's task ops start flowing.
///
/// Scanned across **every** event one delivery produced, not just the first: a
/// `key_envelope` op releases whatever was parked waiting for its key, and a
/// `stream.create` can be among them. A driver that read only the first event
/// would never subscribe, and the Stream's tasks would never arrive. However
/// many Streams it names, one frame goes out, for the session's whole set
/// ([`encode_subscribe_session`]).
pub(super) fn subscribe_to_new_streams(
    core: &Core,
    events: &[DomainEvent],
    subscribed: &mut HashSet<[u8; 16]>,
    pending_sends: &mut Vec<Outgoing>,
) {
    let mut grew = false;
    for ev in events {
        let DomainEvent::Created(r) = ev else {
            continue;
        };
        if r.kind() != EntityKind::Stream {
            continue;
        }
        grew |= subscribed.insert(*r.bytes());
    }
    if grew {
        if let Ok(frame) = encode_subscribe_session(core, subscribed) {
            pending_sends.push(Outgoing::Frame(frame));
        }
    }
}
