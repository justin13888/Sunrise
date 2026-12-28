//! Reading the Streams other accounts shared with this one through their
//! relay grants (ADR-0074, #1341).
//!
//! Every `Subscribe` names, beside the account's own streams, each held share
//! a session can read, with its relay grant and its replica's cursors
//! ([`SubscribeSet`]). A frame on one of those ids is the owner's, and is
//! applied in the share's replica by [`Core::apply_shared_envelope`], never by
//! `Core::apply_remote`.
//!
//! The relay says a grant is no longer in force two ways, and names the grant
//! in neither: it refuses the whole `Subscribe` with `403 RELAY_GRANT_REVOKED`,
//! or it ends the event stream with a `RELAY_GRANT_REVOKED` close when one
//! lapses mid-session. Either way [`subscribe_now`] finds which: the account's
//! own streams alone first, then each share added to what was accepted, so
//! the one refused is the one withdrawn. That share is recorded as ended
//! ([`Core::record_shared_grant_revoked`]) and is not named again, and the
//! account's own streams keep syncing on the same session.

use std::collections::HashSet;

use super::frames::{record_granted, SubscribeSet};
use super::{SessionEnd, SyncShared};
use crate::bytes::hex_short;
use crate::core::{Core, SharedRead};
use crate::events::DomainEvent;
use sunrise_error::ErrorCode;
use sunrise_id::{EntityKind, EntityRef};
use sunrise_sync::{Transport, TransportError};
use sunrise_wire_protocol::{ClosePayload, OpBatchPayload};

/// Whether `e` is the relay refusing a grant a `Subscribe` named.
pub(super) fn is_grant_refusal(e: &TransportError) -> bool {
    matches!(e, TransportError::Server { code, .. } if *code == ErrorCode::RelayGrantRevoked.as_str())
}

/// Whether a `Close` is the relay ending the stream because a grant the
/// session reads through lapsed, rather than ending the session: true only
/// while the session reads a share, since no other close names that code.
pub(super) fn is_grant_close(shared: &SyncShared, payload: &[u8]) -> bool {
    !shared.granted_streams().is_empty()
        && ClosePayload::decode(payload).is_ok_and(|c| c.code == ErrorCode::RelayGrantRevoked)
}

/// Send the session's whole `Subscribe` now, and where the relay refuses a
/// grant in it, find which share it was and subscribe without it.
///
/// `Err` is the end a refusal that is not a grant's means, exactly as for a
/// `Subscribe` naming no share.
pub(super) async fn subscribe_now<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    subscribed: &HashSet<[u8; 16]>,
) -> Result<(), SessionEnd> {
    let Ok(set) = SubscribeSet::of(core, subscribed) else {
        return Err(SessionEnd::Disconnected);
    };
    let Ok(frame) = set.encode_with(&set.shares) else {
        return Err(SessionEnd::Disconnected);
    };
    match transport.send_frame(frame).await {
        Ok(()) => {
            record_granted(core, &set.shares);
            Ok(())
        }
        Err(e) if is_grant_refusal(&e) && !set.shares.is_empty() => {
            find_withdrawn(core, transport, &set).await
        }
        Err(e) => Err(SessionEnd::from_transport_error(e)),
    }
}

/// The relay refused `set` for a grant it named: subscribe to the account's
/// own streams, then add each share in turn, so the relay ends serving
/// exactly the shares whose grants are still in force.
///
/// Each refused `Subscribe` leaves the relay serving the last one it
/// accepted, so the set the relay holds after the last try is the own
/// streams and every share kept.
async fn find_withdrawn<T: Transport + ?Sized>(
    core: &Core,
    transport: &mut T,
    set: &SubscribeSet,
) -> Result<(), SessionEnd> {
    let Ok(frame) = set.encode_with(&[]) else {
        return Err(SessionEnd::Disconnected);
    };
    transport
        .send_frame(frame)
        .await
        .map_err(SessionEnd::from_transport_error)?;
    record_granted(core, &[]);
    let mut kept = Vec::with_capacity(set.shares.len());
    for share in &set.shares {
        kept.push(share.clone());
        let Ok(frame) = set.encode_with(&kept) else {
            return Err(SessionEnd::Disconnected);
        };
        match transport.send_frame(frame).await {
            Ok(()) => record_granted(core, &kept),
            Err(e) if is_grant_refusal(&e) => {
                kept.pop();
                withdrawn(core, share.granter_identity_id, share.entry.stream_id);
            }
            Err(e) => return Err(SessionEnd::from_transport_error(e)),
        }
    }
    Ok(())
}

/// The relay will not serve the share of `stream` from `granter` through its
/// grant: record it, so nothing more of it is read or subscribed to.
fn withdrawn(core: &Core, granter: [u8; 16], stream: [u8; 16]) {
    match core.record_shared_grant_revoked(granter, stream) {
        Ok(_) => tracing::warn!(
            ev = "sync.share.grant_revoked",
            err_code = %ErrorCode::RelayGrantRevoked,
            err_kind = "permanent",
            retryable = false,
            result = "stopped",
            stream_h = hex_short(&stream),
            "the relay no longer serves a shared Stream through its grant; it is no longer read, and what was read stays"
        ),
        Err(e) => tracing::warn!(
            ev = "sync.share.grant_revoked",
            err_code = %ErrorCode::RelayGrantRevoked,
            err_kind = "permanent",
            retryable = false,
            result = "failed",
            stream_h = hex_short(&stream),
            cause = %e,
            "the relay no longer serves a shared Stream through its grant, and recording it failed"
        ),
    }
}

/// Apply `batch`, on a Stream the session reads through the share from
/// `granter`, in that share's replica. Returns whether any op was newly
/// applied.
///
/// An envelope the share's reader refuses changes nothing; it is said and
/// skipped, and is not loss evidence: it is the owner's channel, and nothing
/// this device's own resync asks for would replace it.
pub(super) fn apply_batch(core: &Core, granter: [u8; 16], batch: &OpBatchPayload) -> bool {
    let applied = apply_ops(core, granter, batch);
    if applied {
        // The owner's Stream, which no query of this vault answers for: what
        // hears it reads the share again (#1484).
        core.publish_change(DomainEvent::Updated(EntityRef::new(
            EntityKind::Stream,
            batch.stream_id,
        )));
    }
    applied
}

fn apply_ops(core: &Core, granter: [u8; 16], batch: &OpBatchPayload) -> bool {
    let mut applied = false;
    for env in &batch.ops {
        match core.apply_shared_envelope(granter, batch.stream_id, env) {
            Ok(a) => {
                applied |= a.applied > 0;
                if matches!(a.read, SharedRead::Expired | SharedRead::GrantRevoked) {
                    return applied;
                }
            }
            Err(e) => tracing::warn!(
                ev = "sync.share.envelope_refused",
                stream_h = hex_short(&batch.stream_id),
                cause = %e,
                "an envelope of a shared Stream did not apply in its replica"
            ),
        }
    }
    applied
}

/// A cursor gap on a Stream the session reads through a grant that the
/// owner's pinned snapshot did not cover (`snapshot_sync::recover_shared`,
/// ADR-0074 §6), for `reason`: the replica stays missing the ops the relay
/// no longer retains. It is said, and the account's own sync state is not
/// latched for it.
pub(crate) fn note_gap(stream: &[u8; 16], reason: &'static str) {
    tracing::warn!(
        ev = "sync.share.gap",
        err_code = %ErrorCode::SyncCursorGap,
        err_kind = "permanent",
        retryable = false,
        result = "degraded",
        stream_h = hex_short(stream),
        reason,
        "the relay cannot supply ops of a shared Stream its replica never received, and the owner's snapshot did not cover them"
    );
}
