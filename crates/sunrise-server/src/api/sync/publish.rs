//! The upstream publish path and its content addressing.
//!
//! Every symbol here exists to turn one request body into a relay frame plus
//! the routing heads that frame is filtered on: [`ops`] encodes and appends,
//! [`frame_heads`] reads the per-device high-water marks out of the envelopes,
//! [`batch_ops_hash`] is the dedup key, and [`overlaps_stored`] with
//! [`frame_floors`] is the measurement ADR-0033's revisit trigger asks for.

use crate::api::error::{codes, ApiError};
use crate::api::ratelimit::policy::Budget;
use crate::api::ratelimit::Throttled;
use crate::api::signed::{Caller, Signed};
use crate::op_sig::{device_id_of, key_bytes};
use crate::relay::{FanoutClock, FrameHead, RelayFrame};
use crate::relay_log::Appended;
use crate::state::ServerState;
use base64::Engine as _;
use kynos::di::inject::Inject;
use kynos::extract::body::json::Json;
use kynos::extract::params::header::Headers;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use sunrise_error::ErrorCode;
use sunrise_telemetry::{Attr, Count};
use sunrise_wire_protocol::{encode_frame, FrameFlags, MsgKind, OpBatchPayload};

use super::credential::{resolve, SessionHeader};
use crate::api::ids::parse_hex16;

/// The route's description path, as the rate-limit metric labels it.
const OPS: &str = "/api/v1/sync/ops";

/// `POST /api/v1/sync/ops` request body — one `OpBatch`.
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
pub struct OpsRequest {
    /// The stream the batch targets, 32 lowercase hex characters.
    #[schema(pattern = "^[0-9a-f]{32}$")]
    pub stream_id: String,
    /// Client-generated idempotency key for the batch.
    pub batch_id: u64,
    /// The already-encoded `OpEnvelope`s, base64 standard, one per element.
    /// The server never decodes their ciphertext; it reads only the cleartext
    /// routing head to tag the frame for cursor filtering.
    pub ops: Vec<String>,
}

/// `POST /api/v1/sync/ops` response body — the `Ack`.
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
pub struct OpsResponse {
    /// Echoes the acked batch's `batch_id`.
    pub batch_id: u64,
    /// The stream the batch targeted, echoed verbatim — so it is the same 32
    /// lowercase hex characters the request carried.
    #[schema(pattern = "^[0-9a-f]{32}$")]
    pub stream_id: String,
    /// Server wall-clock at which the batch was first seen, for clock-skew
    /// clamping.
    pub server_first_seen_ms: u64,
}

/// Publish one batch of ops.
///
/// A device publishes its own ops and no others: a batch with an op that names
/// another device is refused with `403 AUTH_DEVICE_NOT_OWNER`, and none of it is
/// stored.
///
/// Durable first, and only then the ack. Acking an op the server has not
/// committed would promise a durability that does not exist — and the client
/// drops an acked op from its outbox, so the op would be gone from both sides
/// at once. A storage failure is reported as a 503 with nothing acked, which
/// leaves the batch in the outbox to retry.
///
/// **Re-submitting a batch is safe and is not a second append.** A batch whose
/// ops the channel already holds is acked without being stored or fanned out
/// again, and the ack carries `server_first_seen_ms` from the **first** copy —
/// so a client that re-sends must not read that field as "now". The client
/// cannot avoid re-sending: a session that dies between the append and the ack
/// leaves the batch in the outbox, and every reconnect re-drains it.
///
/// The key is the batch's **content**, not its `batch_id`, and it is the
/// *whole* batch. A re-send that adds an op — one the user made between a lost
/// ack and the reconnect — is different content and therefore a fresh append,
/// so the ops it repeats are stored twice. Re-applying them is harmless,
/// because ops are idempotent; what it costs is the relay's disk and fan-out.
/// A client that wants to avoid that persists its batch partition rather than
/// re-grouping its outbox.
//
// See `batch_ops_hash` for why the key is the content rather than the
// `batch_id`.
//
// The key is the *whole* batch, which bounds what "already seen" can mean. Two
// of the three re-send shapes are covered: an in-session retransmit replays
// `InflightBatch.frame` verbatim, and a reconnect that adds nothing to the
// outbox re-drains the same ops. An **active** client is not.
// `Core::sync_outbox_grouped` gives the driver every unacked op for a stream,
// which it cuts into batches from the front each time, so a user who edits between a lost ack and the reconnect
// makes session 2 send `[O1, O2]` where session 1 sent `[O1]`: different
// content, a `Fresh` append, and `O1` stored twice. Re-applying it is harmless
// — ops are idempotent — but the relay pays the disk and fan-out cost, and
// nothing upstream prevents it. That is the stated guarantee rather than a
// pending gap: ADR-0033 (`docs/11-adr/0033-relay-batch-dedup-is-whole-batch.md`)
// rejects a per-op key here — the relay stores frames, not ops, so saving the
// disk would mean filtering an op out and re-deriving the heads, and a per-op
// table would need its own tie to retention, because forgetting an op id is
// precisely what lets a legitimate replay through — and names the client-side
// fix (persist the partition in the outbox) as the cheaper one if it is ever
// measured to matter.
//
// The paragraphs above this one are `///` and reach the published
// `description`, because a client author needs them to write a correct
// retry. Everything below stays `//`: it is the argument for the design
// rather than the contract, and an operation description is not where a
// reader should meet ADR-0033.
#[kynos::post("/api/v1/sync/ops", operation_id = "publishOps")]
pub async fn ops(
    Inject(state): Inject<ServerState>,
    Headers(header): Headers<SessionHeader>,
    Signed {
        caller,
        value: body,
    }: Signed<OpsRequest>,
) -> Result<Json<OpsResponse>, Throttled> {
    // The start of `sunrise_sync_fanout_latency_seconds`: the batch has been
    // read and its signature checked, and everything the relay does to it from
    // here — the rate charge, the durable append, the broadcast — is the
    // relay's leg of the end-to-end budget. A monotonic reading, not the
    // injected wall clock, because it measures a duration.
    let accepted = tokio::time::Instant::now();
    let now_ms = state.clock.now_ms();
    state
        .limiter
        .charge(&state, OPS, Budget::SyncRequests, &caller, 1)
        .await?;
    let (_, session) = resolve(&state, &header, &caller, now_ms).await?;
    // A session opened before the deletion was confirmed must not keep
    // writing into a log the erasure is about to remove.
    crate::api::account_deletion::refuse_if_pending_deletion(&state, &session.account_id).await?;
    let stream_id = parse_hex16(&body.stream_id, "stream_id")?;
    // Per op, before anything is stored: a refused batch stays in the outbox.
    let (limiter, n_ops) = (&state.limiter, body.ops.len() as u64);
    limiter
        .charge(&state, OPS, Budget::Ops, &caller, n_ops)
        .await?;

    let ops = decode_ops(&body.ops)?;
    refuse_anothers(&caller, &ops)?;

    // Rebuild the frame the socket used to receive, so everything downstream —
    // durable append, head extraction, fan-out, replay — is the code that
    // already exists rather than a second encoding of the same thing.
    let batch = OpBatchPayload {
        ops,
        batch_id: body.batch_id,
        stream_id,
    };
    let payload = batch
        .encode()
        .map_err(|_| ApiError::validation("batch could not be encoded"))?;
    let frame = encode_frame(MsgKind::OpBatch, FrameFlags::EMPTY, &payload)
        .map_err(|_| ApiError::validation("batch could not be framed"))?;

    let heads = frame_heads(&batch);

    // Read before the append, and only useful before it: afterwards this
    // batch's own ops are what the channel holds, and every append would look
    // like a re-send of itself. One indexed read on the publish path is the
    // price of the measurement ADR-0033's revisit trigger names; a read that
    // fails costs the measurement and never the append, which is about to fail
    // on its own and say so.
    let stored_heads = state
        .store
        .relay_device_heads((session.account, stream_id))
        .await
        .unwrap_or_default();

    let _order = publish_order(&state, (session.account, stream_id)).await;
    let appended = append(
        &state,
        &session,
        (session.account, stream_id),
        (&frame, &heads),
        &batch,
        now_ms,
    )
    .await
    .map_err(|e| {
        tracing::error!(
            ev = "srv.relay.append_failed",
            err_code = %ErrorCode::RelayStorageUnavailable,
            err_kind = "transient",
            retryable = true,
            result = "failed",
            stream_h = %crate::logging::id_h(&stream_id),
            cause = %e,
            "could not persist an op batch; refusing to ack it"
        );
        state.metrics.incr("sunrise_relay_append_failed_total");
        ApiError::unavailable("relay could not durably store the batch")
    })?;

    let first_seen_ms = match appended {
        Appended::Fresh {
            first_seen_ms,
            evicted,
            frame_id,
        } => {
            // What retention deleted to make room, in the same transaction
            // that stored this batch.
            if evicted > 0 {
                state
                    .metrics
                    .add("sunrise_relay_log_evicted_total", evicted);
            }
            let out = (frame_id, frame, heads, batch.ops.len() as u64);
            fan_out(&state, &session, stream_id, out, accepted);
            wake_offline_peers(&state, &session, stream_id);
            // Fresh by the whole-batch key, and yet carrying ops this channel
            // already holds: the re-partitioned re-send ADR-0033 accepted and
            // could not see. Counted, never refused — the batch is stored and
            // fanned out exactly as before.
            if overlaps_stored(&batch, &stored_heads) {
                state.metrics.incr("sunrise_relay_batch_overlap_total");
            }
            count_received(&state.metrics, batch.ops.len());
            first_seen_ms
        }
        // No publish: a second fan-out would hand every live subscriber an op
        // it already applied. Idempotent, but it is bandwidth and log noise
        // proportional to how flaky the *sender's* link is.
        Appended::Duplicate { first_seen_ms } => {
            state.metrics.incr("sunrise_relay_batch_duplicate_total");
            tracing::debug!(
                ev = "srv.relay.batch_duplicate",
                stream_h = %crate::logging::id_h(&stream_id),
                batch_id = body.batch_id,
                first_seen_ms,
                "op batch already stored; re-acking the first copy"
            );
            first_seen_ms
        }
    };

    Ok(Json(OpsResponse {
        batch_id: body.batch_id,
        stream_id: body.stream_id,
        server_first_seen_ms: first_seen_ms,
    }))
}

/// Refuse a batch with an op in another device's name.
///
/// The relay files an op by the device its header names, and how far each device
/// got is then what a restored relay is compared with, what a subscriber's gaps
/// are found by and what says that a revocation was withdrawn. A device that could
/// write there in another's name could hide what the other lost. No device has a
/// reason to: every client queues only what it wrote.
///
/// The name is held against the key the request is signed with, which the id is
/// derived from, and not against the id the device registered under, which it
/// chose. An op that cannot be parsed names nobody. A caller that did not sign has
/// no key to go by.
fn refuse_anothers(caller: &Caller, ops: &[Vec<u8>]) -> Result<(), ApiError> {
    let Some(device) = &caller.device else {
        return Ok(());
    };
    let own = key_bytes(&device.device_pub_s).map(|key| device_id_of(&key));
    let is_anothers = |op: &Vec<u8>| {
        sunrise_cbor::decode_envelope_header(op).is_ok_and(|head| Some(head.device_id) != own)
    };
    if !ops.iter().any(is_anothers) {
        return Ok(());
    }
    tracing::warn!(
        ev = "srv.relay.anothers_op",
        account_h = %crate::logging::account_h(&caller.principal.account.account_id),
        device_h = %crate::logging::device_h(&device.device_id),
        "a device published an op in another device's name; the batch was refused"
    );
    Err(ApiError::forbidden(
        codes::AUTH_DEVICE_NOT_OWNER,
        "an op in the batch names another device than the one that signed the request",
    ))
}

/// The channel's publish order, held by the caller until its fan-out has
/// published, so the channel's frames reach the hub in the order the log
/// numbered them (`RelayHub::ordered`). `None` on a hub the cluster's bus
/// feeds: nothing is published from the request there, and the bus reads each
/// channel in log order itself.
async fn publish_order(
    state: &ServerState,
    key: crate::relay::StreamKey,
) -> Option<tokio::sync::OwnedMutexGuard<()>> {
    if state.relay.fed() {
        None
    } else {
        Some(state.relay.ordered(key).await)
    }
}

/// Broadcast a freshly stored batch to the channel's live streams, timed from
/// `accepted` by the frame's [`FanoutClock`].
///
/// Not on a hub the cluster's bus feeds: there the bus delivers this frame to
/// every node, this one included, in log order (`crate::relay`'s §Several
/// nodes).
fn fan_out(
    state: &ServerState,
    session: &crate::sync_session::Session,
    stream_id: [u8; 16],
    (id, frame, heads, n_ops): (u64, Vec<u8>, Vec<FrameHead>, u64),
    accepted: tokio::time::Instant,
) {
    if state.relay.fed() {
        return;
    }
    tracing::debug!(
        ev = "srv.relay.fanout",
        stream_h = %crate::logging::id_h(&stream_id),
        n_bytes = frame.len() as u64,
        "op batch republished"
    );
    state.relay.publish(
        (session.account, stream_id),
        RelayFrame {
            from: session.conn,
            id,
            bytes: frame,
            n_ops,
            heads,
            fanout: Some(FanoutClock::start(accepted, state.metrics.clone())),
        },
    );
}

/// The durable append of one batch, traced as `relay.append` with its store
/// transaction beneath it.
///
/// The span is ended before this returns, so the fan-out that follows a fresh
/// append is its sibling under the request rather than its child. It carries
/// the batch's op count and frame size, and how the append ended; nothing
/// about which stream or whose.
async fn append(
    state: &ServerState,
    session: &crate::sync_session::Session,
    key: crate::relay::StreamKey,
    (frame, heads): (&[u8], &[FrameHead]),
    batch: &OpBatchPayload,
    now_ms: u64,
) -> Result<Appended, crate::store::MetadataError> {
    use sunrise_telemetry::FutureExt as _;
    let span = sunrise_telemetry::span(
        "relay.append",
        [
            Attr::count(Count::Ops, batch.ops.len() as u64),
            Attr::count(Count::Bytes, frame.len() as u64),
        ],
    );
    let ops_h = batch_ops_hash(&batch.ops);
    let appended = state
        .store
        .relay_append_from(
            session.conn,
            &session.account_id,
            key,
            frame,
            heads,
            batch.ops.len() as u64,
            ops_h.as_ref(),
            batch.batch_id,
            now_ms,
            state.durable_caps,
        )
        .with_context(span.context())
        .await;
    match &appended {
        Ok(Appended::Fresh { .. }) => span.set(Attr::result("fresh")),
        Ok(Appended::Duplicate { .. }) => span.set(Attr::result("duplicate")),
        Err(_) => span.fail("relay storage unavailable"),
    }
    appended
}

/// Whether this batch re-sends an op the channel already holds.
///
/// The question ADR-0033's revisit trigger asks, and the one the whole-batch
/// content key cannot answer: a re-send that re-partitions its ops hashes
/// differently, so it is stored and fanned out as new work.
/// `sunrise_relay_batch_duplicate_total` counts the re-sends the key *did*
/// catch, which is the case already handled; this is the near miss.
///
/// Answered from the sequence numbers rather than from per-op identity,
/// because per-op identity is exactly what the relay declined to store. A
/// device's ops reach a channel in sequence order, so the channel's highest
/// sequence for a device is also the boundary of what it has already been
/// sent: an op at or below it has been here before. That reads a re-partition
/// exactly, and it is one-directional about the failure it can have — a batch
/// mixing old ops with new ones is counted, and nothing new is ever counted as
/// old.
fn overlaps_stored(batch: &OpBatchPayload, stored: &HashMap<[u8; 16], u64>) -> bool {
    frame_floors(batch)
        .iter()
        .any(|(device, floor)| stored.get(device).is_some_and(|head| floor <= head))
}

/// The lowest sequence this batch carries for each device.
///
/// The mirror of [`frame_heads`], and undecodable ops are skipped by both: a
/// frame the relay cannot parse is never filtered on, and it is not measured
/// on either.
fn frame_floors(batch: &OpBatchPayload) -> HashMap<[u8; 16], u64> {
    let mut lowest: HashMap<[u8; 16], u64> = HashMap::new();
    for op in &batch.ops {
        if let Ok(head) = sunrise_cbor::decode_envelope_header(op) {
            let slot = lowest.entry(head.device_id).or_insert(u64::MAX);
            *slot = (*slot).min(head.seq);
        }
    }
    lowest
}

/// Domain-separated content hash of a batch's ops, or `None` for an empty one.
///
/// The relay dedups on this rather than on the request's `batch_id` because the
/// `batch_id` is not durable: `sync_driver.rs` initialises the counter inside
/// `session()`, so it restarts at 1 on every reconnect and a key containing it
/// would read session 2's first batch as session 1's — dropping it while acking
/// it, which is how an acked batch disappears from the client's outbox and the
/// server at once.
///
/// The hash covers the op count and each op's length before its bytes, so no
/// re-partitioning of the same concatenated ops collides with another batch.
/// `None` for an empty batch: there is no content to be the same as, and three
/// empty batches are three events.
fn batch_ops_hash(ops: &[Vec<u8>]) -> Option<[u8; 32]> {
    if ops.is_empty() {
        return None;
    }
    let mut h = blake3::Hasher::new();
    h.update(b"sunrise.relay.batch.v1");
    h.update(&(ops.len() as u64).to_le_bytes());
    for op in ops {
        h.update(&(op.len() as u64).to_le_bytes());
        h.update(op);
    }
    Some(*h.finalize().as_bytes())
}

/// The per-device high-water marks a batch carries, read from the envelopes'
/// cleartext routing headers. The ciphertext is never touched.
fn frame_heads(batch: &OpBatchPayload) -> Vec<FrameHead> {
    let mut highest: HashMap<[u8; 16], u64> = HashMap::new();
    for op in &batch.ops {
        if let Ok(head) = sunrise_cbor::decode_envelope_header(op) {
            let slot = highest.entry(head.device_id).or_insert(0);
            *slot = (*slot).max(head.seq);
        }
    }
    let mut out: Vec<FrameHead> = highest
        .into_iter()
        .map(|(device_id, max_seq)| FrameHead { device_id, max_seq })
        .collect();
    out.sort_by_key(|h| h.device_id);
    out
}

/// `sunrise_sync_ops_received_total` and `sunrise_sync_batch_ops`, for a batch
/// that was stored.
///
/// Fresh batches only: a duplicate is the same ops acked a second time, and
/// counting it would make this rate track reconnect churn rather than the work
/// clients authored. `sunrise_relay_batch_duplicate_total` counts that.
fn count_received(metrics: &crate::Metrics, n_ops: usize) {
    metrics.add("sunrise_sync_ops_received_total", n_ops as u64);
    #[allow(clippy::cast_precision_loss)]
    metrics.observe(
        "sunrise_sync_batch_ops",
        &[],
        crate::metrics::COUNT_BUCKETS,
        n_ops as f64,
    );
}

/// Tell the push dispatcher a fresh batch landed, so the account's devices
/// with no stream open learn of it by a wake-up, and so do the devices of
/// every account holding a viewer grant in force on the Stream (ADR-0074).
///
/// A queue push and nothing more: the token lookup and the send happen on the
/// dispatcher's own task, so the append is neither slowed nor failed by them.
/// The viewers' wakes need the grants read first, which happens on a task of
/// its own for the same reason, and only when a push provider is configured.
fn wake_offline_peers(
    state: &ServerState,
    session: &crate::sync_session::Session,
    stream_id: [u8; 16],
) {
    state.push.notify(
        state,
        crate::push::Wake {
            account_id: session.account_id.clone(),
            stream_id,
            origin: session.device_id.clone(),
            kind: crate::push::PushKind::Sync,
        },
    );
    if state.push.provider().is_none() {
        return;
    }
    let state = state.clone();
    let owner_id = session.account_id.clone();
    tokio::spawn(async move {
        for viewer in viewers_in_force(&state, &owner_id, stream_id).await {
            state.push.notify(
                &state,
                crate::push::Wake {
                    account_id: viewer,
                    stream_id,
                    // The publishing device is the owner's: no device of a
                    // viewer's account already holds the batch.
                    origin: None,
                    kind: crate::push::PushKind::Sync,
                },
            );
        }
    });
}

/// The accounts holding a viewer grant in force on `owner_id`'s `stream_id`,
/// each once. A store that cannot answer wakes no viewer, and says so: the
/// batch is stored, and the viewer's next stream replays it.
async fn viewers_in_force(state: &ServerState, owner_id: &str, stream_id: [u8; 16]) -> Vec<String> {
    let grants = match state.store.viewer_grants(owner_id).await {
        Ok(grants) => grants,
        Err(e) => {
            tracing::error!(
                ev = "srv.push.lookup_failed",
                provider = state.push.provider().unwrap_or_default(),
                account_h = %crate::logging::account_h(owner_id),
                cause = %e,
                "could not read the viewer grants; no viewer is woken for this batch"
            );
            return Vec::new();
        }
    };
    let now_ms = state.clock.now_ms();
    let mut viewers: Vec<String> = grants
        .into_iter()
        .filter(|g| g.owner_id == owner_id && g.stream_id == stream_id)
        .filter_map(|g| {
            g.recipient_id
                .clone()
                .filter(|recipient| g.serves(recipient, now_ms))
        })
        .collect();
    viewers.sort_unstable();
    viewers.dedup();
    viewers
}

/// The op ciphertexts of a batch, out of the base64 the body carries them in.
fn decode_ops(ops: &[String]) -> Result<Vec<Vec<u8>>, ApiError> {
    ops.iter()
        .map(|o| {
            base64::engine::general_purpose::STANDARD
                .decode(o)
                .map_err(|_| ApiError::validation("ops entries must be base64"))
        })
        .collect()
}

#[cfg(test)]
mod frozen_domain {
    use sunrise_crypto_test_vectors::protocol::relay_batch;

    /// `sunrise.relay.batch.v1`, anchored to a frozen literal.
    ///
    /// The relay dedups a retried publish on this hash and on nothing else
    /// (ADR-0033), and the hash is computed on the server from bytes the client
    /// sent — the rule itself never travels. A build whose hash moved would
    /// read a retry as a new batch and append every op twice, while the client
    /// reported success both times.
    ///
    /// The expectation is a literal in `sunrise-crypto-test-vectors`, a crate
    /// with no dependencies, so renaming the domain string here cannot be made
    /// to pass by editing the test beside it.
    #[test]
    fn the_batch_dedup_hash_is_byte_exact() {
        let ops = vec![relay_batch::OP_ONE.to_vec(), relay_batch::OP_TWO.to_vec()];
        assert_eq!(
            super::batch_ops_hash(&ops),
            Some(relay_batch::HASH),
            "the sunrise.relay.batch.v1 dedup key drifted — every in-flight \
             retry would be read as a new batch"
        );
        assert!(
            super::batch_ops_hash(&[]).is_none(),
            "an empty batch has no content to be the same as"
        );
    }
}
