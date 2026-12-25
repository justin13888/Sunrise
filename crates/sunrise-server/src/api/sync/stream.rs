//! The SSE downstream: replay, fan-out, and the reasons a stream ends.
//!
//! The only async, task-spawning half of this surface and the only consumer of
//! the relay's live subscriptions. [`events`] opens a stream, [`spawn_stream`]
//! replays the durable log into it, and [`live_loop`] drives the fan-out
//! alongside the token deadline and the revocation re-check. [`SyncEvent`] is
//! the event vocabulary all of that emits, and [`KEEP_ALIVE_SECS`] with
//! [`STREAM_BUFFER`] are the two bounds a long-lived stream is held to.

use crate::api::error::{codes, ApiError};
use crate::api::ratelimit::policy::Budget;
use crate::api::ratelimit::store::Permit;
use crate::api::ratelimit::Throttled;
use crate::api::signed::SignedParts;
use crate::relay::{CursorGap, RelayFrame};
use crate::state::ServerState;
use crate::sync_session::Session;
use base64::Engine as _;
use kynos::di::inject::Inject;
use kynos::extract::params::header::Headers;
use kynos::extract::sse::LastEventId;
use kynos::response::stream::sse::{Event, KeepAlive, Sse};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use sunrise_error::ErrorCode;
use sunrise_telemetry::{Attr, Count};

use super::credential::{resolve, SessionHeader};
use super::resume::{Positions, ResumeId};

/// How often the stream emits a keep-alive comment.
///
/// The `Ping`/`Pong` exchange this replaces existed to keep an idle socket from
/// being reaped by an intermediary. A comment does the same job with no frame
/// type and nothing for the client to answer.
///
/// The shipped reverse-proxy configurations (`deploy/`) set their read and
/// idle timeouts well above this, so a quiet stream is never cut between two
/// comments.
pub const KEEP_ALIVE_SECS: u64 = 15;

/// How many events may queue for a slow reader before the stream is dropped.
///
/// The socket had the same bound implicitly through `broadcast`'s ring; making
/// it explicit is what keeps one stalled client from growing a queue instead of
/// being disconnected.
const STREAM_BUFFER: usize = 256;

/// The `reason` of the `closed` event a draining server ends a stream with.
///
/// The code beside it is `SYNC_NETWORK_UNAVAILABLE`, which the catalogue marks
/// transient and retryable, so a client reconnects with backoff and reaches
/// whichever relay is serving next. A code of its own would read better and
/// would park every client released before it: a close code a build cannot
/// read is not retryable there, by design (`sunrise-sync`'s `closed` arm).
const DRAINING: &str = "relay is shutting down";

/// The `reason` of the `closed` event a subscriber too slow for the live
/// fan-out is ended with. Retryable, and resumed from the last frame sent.
const LAGGED: &str = "stream fell behind; reconnect to resume";

/// One event on the sync stream.
///
/// `itemSchema`-typed, which is what OpenAPI 3.2 adds and 3.1 has no way to
/// say: each event of the `text/event-stream` body is described rather than the
/// body being an opaque string.
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SyncEvent {
    /// A batch of ops, as the verbatim wire frame, base64 standard.
    Ops {
        /// The stream it belongs to.
        stream_id: String,
        /// The frame, exactly as the relay stored it.
        frame: String,
    },
    /// How many ops the replay of a stream's retained backlog will still
    /// deliver. Sent once per stream per stream open with a replay, right
    /// after its first `ops`, and counting the replayed frames after that
    /// one, so a client can show its catch-up as "n of N" (#459). Not sent
    /// for a stream with nothing to replay, which adds nothing to a total.
    ///
    /// After the first frame rather than before it, so a statement never
    /// delays a frame: a client that reopens its stream faster than one slow
    /// frame arrives still makes progress on every reopen.
    ///
    /// Additive: a client that predates it drops an event kind it does not
    /// know, and loses nothing but the total.
    Backlog {
        /// The stream about to be replayed.
        stream_id: String,
        /// The ops in the replayed frames still to come, summed.
        ops: u64,
    },
    /// The retained backlog for a stream has been fully replayed.
    ///
    /// Never sent where a gap was reported for that stream without the gap
    /// going first: a client must not read "caught up" as "complete".
    CaughtUp {
        /// The stream now live.
        stream_id: String,
    },
    /// The subscriber's cursor predates what retention still holds.
    Gap {
        /// The stream with the hole.
        stream_id: String,
        /// The canonical error code, always `SYNC_CURSOR_GAP`.
        code: String,
        /// Which devices, and how far the loss runs.
        reason: String,
    },
    /// The session is over. The stream ends after this.
    Closed {
        /// The canonical error code a client can branch on.
        code: String,
        /// Diagnostic detail.
        reason: String,
    },
}

/// The live op stream for this session.
///
/// Backpressure and disconnect are the stream's own: events are pulled one at a
/// time and never ahead, and a client that goes away drops the body, which
/// drops the stream, which drops the relay receivers it holds.
///
/// # The resume order, enforced
///
/// A `Last-Event-ID` and a `Subscribe`'s cursors are two different statements:
/// the id is what the client *received* on a stream, the cursors are what it
/// *applied* to its op log. They agree right up until the moment they matter —
/// a frame delivered but not committed, which is what a crash between receipt
/// and commit leaves behind, and which is exactly when a client re-sends
/// `Subscribe` to recover.
///
/// `relay_replay_after` selects on the id alone when one is present, so
/// serving that pair would skip the very frames the cursors asked for and
/// report `caught_up` over the hole. Rather than pick one silently, a resume
/// id presented on the **first stream after a `Subscribe`** is refused with
/// `400 SYNC_RESUME_CONFLICT`; the client drops the id and reopens, and gets
/// cursor-selected replay. An ordinary reconnect — a stream following another
/// stream of the same session — is untouched and still resumes on its id.
///
/// The alternative, unioning the two filters, was rejected because the cursors
/// only advance when a client sends a new `Subscribe`: a client that resumes
/// correctly for a week on `Last-Event-ID` would have every frame since its
/// last `Subscribe` replayed on every reconnect, which is not resumption at
/// all. The alternative of documenting the precedence and leaving the server
/// alone leaves a data-loss hazard as a client's responsibility to read
/// carefully, which is what the wire protocol document already declined to do
/// by calling clearing the id on `Subscribe` part of the client contract.
#[kynos::get("/api/v1/sync/events", operation_id = "syncEvents")]
pub async fn events(
    Inject(state): Inject<ServerState>,
    Headers(header): Headers<SessionHeader>,
    LastEventId(resume): LastEventId,
    SignedParts(caller): SignedParts,
) -> Result<Sse<EventStream>, Throttled> {
    let now_ms = state.clock.now_ms();
    state
        .limiter
        .charge(
            &state,
            "/api/v1/sync/events",
            Budget::SyncRequests,
            &caller,
            1,
        )
        .await?;
    let (id, session) = resolve(&state, &header, &caller, now_ms).await?;
    // A grant checked at subscribe can have been withdrawn or have expired
    // since; the replay below must not serve the owner's backlog through it.
    for shared in &session.shared {
        let held = super::grants::in_force(
            &state,
            &shared.grant_id,
            &session.account_id,
            Some(&shared.stream_id),
            now_ms,
        )
        .await?;
        if held.is_none() {
            return Err(super::grants::not_in_force().into());
        }
    }
    // Held by the stream's task and released when it ends, which includes
    // the client going away: `live_loop` watches for that.
    let slot = state
        .limiter
        .open_stream(&state, "/api/v1/sync/events", &caller)?;
    // A zero is not a resume point: `relay_replay_after` already reads 0 as
    // "first connection", so it carries no claim to conflict with. An id of
    // either form is a claim here, whether or not it would apply below.
    let claim = resume.as_deref().and_then(ResumeId::parse);

    if claim.is_some() && session.subscribe_unserved {
        state.metrics.incr("sunrise_sync_resume_conflict_total");
        tracing::warn!(
            ev = "srv.sync.resume_conflict",
            err_code = %ErrorCode::SyncResumeConflict,
            err_kind = "permanent",
            retryable = false,
            account_h = %crate::logging::account_h(&session.account_id),
            n_streams = session.streams.len() as u64,
            "a resume id was presented on the first stream after a subscribe"
        );
        return Err(ApiError::validation_coded(
            codes::SYNC_RESUME_CONFLICT,
            "Last-Event-ID and a fresh Subscribe are two different positions; \
             reopen without the id to replay from the cursors",
        )
        .into());
    }
    // The set is served from here on, so the ids this stream mints are a
    // statement about it and the next reconnect may resume on one.
    if session.subscribe_unserved {
        state
            .sessions
            .update(&id, now_ms, |s| s.subscribe_unserved = false)
            .await
            .map_err(ApiError::from)?;
    }

    // Each stream resumes on its own position, never on another stream's: a
    // single id across several streams is what skipped frames (#1263).
    let sids: Vec<[u8; 16]> = session.streams.iter().map(|e| e.stream_id).collect();
    let positions = Positions::open(&sids, claim.as_ref());

    state.metrics.incr("sunrise_sync_stream_total");
    // `resumed` is the reason this event is worth emitting rather than
    // deleting from the catalogue: a stream that opens cold is a client that
    // has no `Last-Event-ID` to present, and a step change in the cold rate
    // after a deploy is clients losing the id rather than choosing not to use
    // it. The counter beside this one cannot tell those apart.
    tracing::info!(
        ev = "srv.sync.stream_open",
        account_h = %crate::logging::account_h(&session.account_id),
        resumed = claim.is_some(),
        "sync event stream opened"
    );

    Ok(Sse::new(spawn_stream(
        state,
        id,
        session,
        (positions, claim.is_some()),
        slot,
    ))
    .keep_alive(
        KeepAlive::new()
            .interval(std::time::Duration::from_secs(KEEP_ALIVE_SECS))
            .comment("sunrise"),
    ))
}

/// The stream [`events`] returns.
pub type EventStream =
    futures_util::stream::BoxStream<'static, Result<Event<SyncEvent>, std::convert::Infallible>>;

/// Drive the session's fan-out into a stream.
///
/// A task feeding a bounded channel rather than a hand-written `poll_next`,
/// because what has to happen here is a `select!` over several sources — the
/// per-stream live receivers, the token deadline, the revocation re-check — and
/// that is the shape the socket loop already had. Dropping the returned stream
/// drops the receiver, which `live_loop` notices at once, which ends the task.
///
/// `slot` is the device's stream permit, moved into the task so it is held
/// exactly as long as the task runs.
///
/// `resumed` is whether a resume id was presented, as `srv.sync.stream_open`
/// records it: a statement about the header, not about whether it applied.
///
/// `positions` is where each stream resumes, and the task carries it on: every
/// `ops` event it sends, replayed or live, is stamped with every stream's
/// position after that event, so a client that drops anywhere resumes each
/// stream on its own id rather than on whichever stream it heard from last.
///
/// Traced as one long-lived `sync.stream` span, a child of the request that
/// opened it and ended with the task, rather than a span per frame: a stream
/// can live for hours, and a trace of one is its shape — `gap`, `caught_up`,
/// each live `frame`, and the reason it `closed` — as events on that span.
/// The task runs under the span's context, so the replay read and the
/// revocation re-checks are its children. Which streams, and whose, is not
/// span data.
fn spawn_stream(
    state: ServerState,
    id: String,
    session: Session,
    (mut positions, resumed): (Positions, bool),
    slot: Option<Permit>,
) -> EventStream {
    use futures_util::StreamExt as _;
    use sunrise_telemetry::FutureExt as _;
    let (tx, rx) = tokio::sync::mpsc::channel::<Event<SyncEvent>>(STREAM_BUFFER);
    let span = stream_span(&session, resumed);
    let cx = span.context();

    tokio::spawn(async move {
        let span = span;
        let _slot = slot;
        // Counted for as long as this task runs, replay included, so
        // `sunrise_sync_streams_active` is every stream a client holds open
        // and the shutdown log can say how many streams the drain ended.
        let _open = state.drain.track_stream();
        // The device is online for exactly as long as this task runs, so the
        // push dispatcher does not wake a device already receiving the ops.
        let _present = state.push.hold(session.device_id.as_deref());
        let mut receivers = Vec::new();

        // Live receiver FIRST, then the durable read. A frame published between
        // the two arrives on both paths and the client's op-log gate makes that
        // a no-op; the reverse order would drop it entirely.
        for (i, entry) in session.streams.iter().enumerate() {
            let sid = entry.stream_id;
            // The owner's channel for a stream read through a viewer grant,
            // the session's own for every other (ADR-0074).
            let channel = session.channel(sid);
            receivers.push((sid, state.relay.subscribe_live(channel)));

            let cursors: HashMap<[u8; 16], u64> = entry
                .cursors
                .iter()
                .map(|c| (c.device_id, c.last_applied_seq))
                .collect();
            // Between the two, on a hub the cluster's bus feeds: the bus then
            // publishes everything that commits after this, so the read below
            // and the receiver above still overlap rather than leave a hole.
            let replay = match state.relay.prime(channel).await {
                Ok(()) => {
                    state
                        .store
                        .relay_replay_after(
                            channel,
                            positions.after(i).unwrap_or(0),
                            &cursors,
                        )
                        .await
                }
                Err(e) => Err(e),
            };
            let (frames, gaps) = match replay {
                Ok(v) => v,
                Err(e) => {
                    tracing::error!(
                        ev = "srv.relay.replay_failed",
                        err_code = %ErrorCode::RelayStorageUnavailable,
                        err_kind = "transient",
                        retryable = true,
                        result = "failed",
                        stream_h = %crate::logging::id_h(&sid),
                        cause = %e,
                        "could not read the durable op log"
                    );
                    // Never CaughtUp here: the client would record a
                    // completeness it has no basis for.
                    span.event("closed", [Attr::reason("replay_failed")]);
                    span.fail("op log unreadable");
                    let _ = tx
                        .send(closed(
                            ErrorCode::RelayStorageUnavailable,
                            "relay could not read its op log",
                        ))
                        .await;
                    return;
                }
            };

            // A gap goes out BEFORE the partial replay and before CaughtUp, so
            // a client cannot read "caught up" as "complete".
            if !gaps.is_empty() {
                state.metrics.incr("sunrise_relay_cursor_gap_total");
                tracing::warn!(
                    ev = "srv.relay.cursor_gap",
                    err_code = %ErrorCode::SyncCursorGap,
                    err_kind = "permanent",
                    retryable = false,
                    stream_h = %crate::logging::id_h(&sid),
                    n_devices = gaps.len() as u64,
                    "subscriber cursor predates durable retention"
                );
                span.event("gap", []);
                let event = Event::new(SyncEvent::Gap {
                    stream_id: hex::encode(sid),
                    code: ErrorCode::SyncCursorGap.to_string(),
                    reason: gap_reason(&gaps),
                });
                if tx.send(event).await.is_err() {
                    return;
                }
            }
            if !send_replay(&state, &tx, (i, sid), frames, &mut positions).await {
                return;
            }
            let caught_up = Event::new(SyncEvent::CaughtUp {
                stream_id: hex::encode(sid),
            });
            if tx.send(caught_up).await.is_err() {
                return;
            }
            span.event("caught_up", []);
        }

        let account_h = crate::logging::account_h(&session.account_id);
        let reason = live_loop(state, id, session, (receivers, positions), tx, &span).await;
        span.event("closed", [Attr::reason(reason)]);
        tracing::info!(ev = "srv.sync.stream_closed", account_h = %account_h, "event stream ended");
    }.with_context(cx));

    futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|event| (Ok(event), rx))
    })
    .boxed()
}

/// Send `sid`'s retained `frames`, with the `backlog` statement after the
/// first. `false` when the client has gone.
///
/// After the first frame, never before it: a stream reopened faster than one
/// slow frame arrives must still make progress on each reopen, and a
/// statement is not progress.
///
/// `i` is the stream's index in the session's set, and each frame advances
/// its position before the event that carries it is stamped.
async fn send_replay(
    state: &ServerState,
    tx: &tokio::sync::mpsc::Sender<Event<SyncEvent>>,
    (i, sid): (usize, [u8; 16]),
    frames: Vec<crate::relay_log::ReplayFrame>,
    positions: &mut Positions,
) -> bool {
    let after_first: u64 = frames.iter().skip(1).map(|f| f.n_ops).sum();
    for (n, frame) in frames.into_iter().enumerate() {
        positions.sent(i, frame.id);
        let event = Event::new(SyncEvent::Ops {
            stream_id: hex::encode(sid),
            frame: base64::engine::general_purpose::STANDARD.encode(&frame.bytes),
        })
        .id(positions.event_id());
        if tx.send(event).await.is_err() {
            return false;
        }
        state
            .metrics
            .add("sunrise_sync_ops_delivered_total", frame.n_ops);
        if n == 0 && tx.send(backlog(sid, after_first)).await.is_err() {
            return false;
        }
    }
    true
}

/// The `backlog` event sent after a replay's first frame. `ops` is counted
/// from the frames already read, so it is exactly what the replay goes on to
/// send, not an estimate from the head of the log.
fn backlog(sid: [u8; 16], ops: u64) -> Event<SyncEvent> {
    Event::new(SyncEvent::Backlog {
        stream_id: hex::encode(sid),
        ops,
    })
}

/// The `sync.stream` span: whether the stream resumed, and how many streams
/// it subscribes to.
fn stream_span(session: &Session, resumed: bool) -> sunrise_telemetry::SpanGuard {
    sunrise_telemetry::span(
        "sync.stream",
        [
            Attr::resumed(resumed),
            Attr::count(Count::Streams, session.streams.len() as u64),
        ],
    )
}

/// The live half: fan-out, the token deadline, and the revocation re-check.
///
/// Returns why it ended, as the literal the `closed` span event carries, and
/// marks each live frame it delivers as a `frame` event on `span`.
///
/// The receivers are in the session's stream order, so a receiver's index is
/// its stream's index in `positions`.
async fn live_loop(
    state: ServerState,
    id: String,
    session: Session,
    (mut receivers, mut positions): (Receivers, Positions),
    tx: tokio::sync::mpsc::Sender<Event<SyncEvent>>,
    span: &sunrise_telemetry::SpanGuard,
) -> &'static str {
    let recheck = std::time::Duration::from_millis(state.config.device_recheck_ms.max(1));
    let mut ticker = tokio::time::interval(recheck);
    ticker.tick().await;
    let draining = state.drain.wait();
    tokio::pin!(draining);

    loop {
        let next = recv_first(&mut receivers);
        tokio::select! {
            biased;

            // First, so a busy stream cannot hold the drain open: kynos waits
            // for every response to finish, and this one never would.
            () = &mut draining => {
                tracing::info!(
                    ev = "srv.sync.stream_drained",
                    account_h = %crate::logging::account_h(&session.account_id),
                    "server is draining; ending the stream with a retryable close"
                );
                let _ = tx.send(closed(ErrorCode::SyncNetworkUnavailable, DRAINING)).await;
                return "draining";
            }

            // The client went away. Without this arm a quiet stream would
            // only notice on its next frame, holding the device's stream
            // slot (and a relay subscription) for a connection nobody reads.
            () = tx.closed() => return "peer_gone",

            Some((i, sid, frame)) = next => {
                let frame = match frame {
                    Ok(frame) => frame,
                    Err(missed) => {
                        end_lagged(&state, &session, &tx, (sid, missed)).await;
                        return "lagged";
                    }
                };
                // The session's own batches are not echoed back to it: it
                // already has them, and applying its own op twice is exactly
                // what the op-log gate then has to undo.
                //
                // Skipping it still closes this copy on the frame's fan-out
                // clock: this session was one of the receivers the publish
                // counted, and a receiver that never closes keeps the batch
                // out of `sunrise_sync_fanout_latency_seconds` altogether. It
                // closes as a skip, not a delivery, so a batch only its
                // author's stream received is not observed.
                if frame.from == session.conn {
                    if let Some(clock) = &frame.fanout {
                        clock.skip();
                    }
                    continue;
                }
                let event = Event::new(SyncEvent::Ops {
                    stream_id: hex::encode(sid),
                    frame: base64::engine::general_purpose::STANDARD.encode(&frame.bytes),
                });
                // Every stream's position, as a replayed frame carries it,
                // so a client that drops here resumes on a position any node
                // can act on. This frame advances only its own stream: a live
                // frame of one channel can overtake a lower-id frame of
                // another, and a single id would resume past that one.
                let event = if frame.id > 0 {
                    positions.sent(i, frame.id);
                    event.id(positions.event_id())
                } else {
                    event
                };
                if tx.send(event).await.is_err() {
                    return "peer_gone";
                }
                state
                    .metrics
                    .add("sunrise_sync_ops_delivered_total", frame.n_ops);
                // Handed to this subscriber's response stream. That is as far
                // as the relay can see: the socket write belongs to the HTTP
                // stack, behind a buffer of `STREAM_BUFFER` events.
                if let Some(clock) = &frame.fanout {
                    clock.settle();
                }
                span.event("frame", []);
            }

            _ = ticker.tick() => {
                let now_ms = state.clock.now_ms();
                // A session outliving its own credential is the defect this
                // check exists for: the bearer was presented once, and the
                // stream is long-lived.
                let live = match state.sessions.get(&id, now_ms).await {
                    Ok(live) => live,
                    // Not knowing is not "expired": the client is told to
                    // retry, and a reopened stream reads the session afresh.
                    // The store logged it; the span records the outage as
                    // the failure it is, as `replay_failed` does.
                    Err(_) => {
                        span.fail("session store unreadable");
                        let _ = tx
                            .send(closed(
                                ErrorCode::RelayStorageUnavailable,
                                "relay could not read its session store",
                            ))
                            .await;
                        return "session_store_unavailable";
                    }
                };
                if live.is_none() {
                    // Answers "why did a working client drop hourly".
                    tracing::warn!(
                        ev = "srv.sync.token_expired",
                        err_kind = "user",
                        account_h = %crate::logging::account_h(&session.account_id),
                        "session bearer passed its exp; ending the stream"
                    );
                    let _ = tx
                        .send(closed(ErrorCode::AuthTokenExpired, "access token expired"))
                        .await;
                    return "token_expired";
                }
                if let Some(reason) = device_recheck(&state, &id, &session, &tx, span).await {
                    return reason;
                }
                if let Some(reason) = grant_recheck(&state, &session, now_ms, &tx, span).await {
                    return reason;
                }
            }
        }
    }
}

/// Revoking a device has to end the stream it already holds, not merely
/// refuse the next one. Returns why the stream ended, if it did.
async fn device_recheck(
    state: &ServerState,
    id: &str,
    session: &Session,
    tx: &tokio::sync::mpsc::Sender<Event<SyncEvent>>,
    span: &sunrise_telemetry::SpanGuard,
) -> Option<&'static str> {
    let device_id = session.device_id.as_deref()?;
    let active = match state
        .store
        .active_device(&session.account_id, device_id)
        .await
    {
        Ok(active) => active,
        // A store that did not answer has not revoked anything: closing
        // `AUTH_DEVICE_REVOKED` would send the user to re-pair over a server
        // fault. The close is retryable, and a reopened stream rechecks
        // (ADR-0062 §1, §4).
        Err(e) => {
            tracing::error!(
                ev = "srv.store.failed",
                err_code = %ErrorCode::RelayStorageUnavailable,
                err_kind = "transient",
                retryable = true,
                cause = %e,
                "storage error"
            );
            span.fail("device store unreadable");
            let _ = tx
                .send(closed(
                    ErrorCode::RelayStorageUnavailable,
                    "relay could not read its device store",
                ))
                .await;
            return Some("device_store_unavailable");
        }
    };
    if active.is_some() {
        return None;
    }
    // Distinct from `token_expired` on purpose: that one means "renew and
    // reconnect", this one means "access was withdrawn, ask the user".
    tracing::warn!(
        ev = "srv.sync.device_revoked",
        err_kind = "user",
        account_h = %crate::logging::account_h(&session.account_id),
        "session device is no longer active; ending the stream"
    );
    // The stream ends either way. A removal the store refused leaves a
    // session that `resolve` still serves, so it is logged where it failed,
    // and the revoked device's own signature is what a later request is
    // refused on.
    let _ = state.sessions.remove(id).await;
    let _ = tx
        .send(closed(ErrorCode::AuthDeviceRevoked, "device revoked"))
        .await;
    Some("device_revoked")
}

/// Whether every viewer grant the session reads through is still in force
/// for its account: not withdrawn by either party, not expired, not gone with
/// an erased account (ADR-0074 §4). Returns why the stream ended, if it did.
///
/// The session itself is kept: its own streams are still its own, and the
/// client re-subscribes without the stream it lost. Ending the relay's
/// service is the hygiene half; the owner's key rotation is what keeps the
/// next epoch from the recipient.
async fn grant_recheck(
    state: &ServerState,
    session: &Session,
    now_ms: u64,
    tx: &tokio::sync::mpsc::Sender<Event<SyncEvent>>,
    span: &sunrise_telemetry::SpanGuard,
) -> Option<&'static str> {
    for shared in &session.shared {
        match super::grants::in_force(
            state,
            &shared.grant_id,
            &session.account_id,
            Some(&shared.stream_id),
            now_ms,
        )
        .await
        {
            Ok(Some(_)) => {}
            Ok(None) => {
                tracing::warn!(
                    ev = "srv.sync.grant_revoked",
                    err_code = %ErrorCode::RelayGrantRevoked,
                    err_kind = "user",
                    account_h = %crate::logging::account_h(&session.account_id),
                    stream_h = %crate::logging::id_h(&shared.stream_id),
                    "a viewer grant this stream reads through is no longer in force; ending the stream"
                );
                let _ = tx
                    .send(closed(
                        ErrorCode::RelayGrantRevoked,
                        "viewer grant withdrawn or expired",
                    ))
                    .await;
                return Some("grant_revoked");
            }
            // Not knowing is not "revoked": the close is retryable, and a
            // reopened stream checks again.
            Err(_) => {
                span.fail("grant store unreadable");
                let _ = tx
                    .send(closed(
                        ErrorCode::RelayStorageUnavailable,
                        "relay could not read its viewer grants",
                    ))
                    .await;
                return Some("grant_store_unavailable");
            }
        }
    }
    None
}

/// One live receiver per stream of the session, in the session's order.
type Receivers = Vec<([u8; 16], tokio::sync::broadcast::Receiver<RelayFrame>)>;

/// End a stream that fell a whole live buffer behind, whose `missed` frames
/// the hub has dropped.
///
/// Carrying on would send the next frame with a position past the lost ones,
/// so a resume would never ask for them. Ended, the client resumes from the
/// last frame it was sent, and the durable log replays the rest.
async fn end_lagged(
    state: &ServerState,
    session: &Session,
    tx: &tokio::sync::mpsc::Sender<Event<SyncEvent>>,
    (stream_id, missed): ([u8; 16], u64),
) {
    state.metrics.incr("sunrise_sync_stream_lagged_total");
    tracing::warn!(
        ev = "srv.sync.stream_lagged",
        err_code = %ErrorCode::SyncNetworkUnavailable,
        err_kind = "transient",
        retryable = true,
        account_h = %crate::logging::account_h(&session.account_id),
        stream_h = %crate::logging::id_h(&stream_id),
        n_dropped = missed,
        "subscriber fell behind the live fan-out; ending the stream so it resumes"
    );
    let _ = tx
        .send(closed(ErrorCode::SyncNetworkUnavailable, LAGGED))
        .await;
}

/// What one receiver yielded: a frame, or how many the hub dropped because
/// this receiver had not read them in time.
type Received = Result<RelayFrame, u64>;

/// Await the first frame from any subscribed stream, with the stream's index
/// in the session's set and its id.
async fn recv_first(
    receivers: &mut [([u8; 16], tokio::sync::broadcast::Receiver<RelayFrame>)],
) -> Option<(usize, [u8; 16], Received)> {
    use futures_util::future::{select_all, FutureExt as _};
    use tokio::sync::broadcast::error::RecvError;
    if receivers.is_empty() {
        // Nothing to receive on: park forever rather than spinning, and let the
        // other `select!` arms drive the session.
        std::future::pending::<()>().await;
        return None;
    }
    let futures: Vec<_> = receivers
        .iter_mut()
        .enumerate()
        .map(|(i, (sid, rx))| {
            let sid = *sid;
            async move {
                match rx.recv().await {
                    Ok(frame) => Some((i, sid, Ok(frame))),
                    Err(RecvError::Lagged(missed)) => Some((i, sid, Err(missed))),
                    Err(RecvError::Closed) => None,
                }
            }
            .boxed()
        })
        .collect();
    let (out, _, _) = select_all(futures).await;
    out
}

/// A terminal event.
fn closed(code: ErrorCode, reason: &str) -> Event<SyncEvent> {
    Event::new(SyncEvent::Closed {
        code: code.to_string(),
        reason: reason.to_owned(),
    })
}

/// A human-readable summary of which devices lost what.
fn gap_reason(gaps: &[CursorGap]) -> String {
    let mut parts: Vec<String> = gaps
        .iter()
        .map(|g| {
            format!(
                "{}:{}..{}",
                crate::logging::id_h(&g.device_id),
                g.cursor,
                g.evicted_through
            )
        })
        .collect();
    parts.sort();
    parts.join(",")
}
