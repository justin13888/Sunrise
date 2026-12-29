//! The [`Transport`] impl: the frame-to-operation table, the read loop, and the
//! one place a trait method reaches the blob and account surfaces.

use super::http::{protocol, MAX_EVENT_BYTES};
use super::SseTransport;
use crate::transport::{
    BlobChunk, BlobCommit, BlobRemoval, BlobRestored, DeviceStandings, IdentityChainPinned,
    KeyBundlePin, KeyBundlePinned, ReinstateOutcome, RelayHeads, RemovedBlob, RevokeOutcome,
    SnapshotPin, SnapshotPinned, ToldRevocation, Transport, TransportError,
};
use async_trait::async_trait;
use base64::Engine as _;
use http_body_util::BodyExt as _;
use sunrise_wire_protocol::{
    decode_frame, encode_frame, AckPayload, CursorEntry, FrameFlags, Hello, HelloAck, MsgKind,
    OpBatchPayload, RefreshTokenAckPayload, RefreshTokenPayload, SubscribePayload,
};

// The three `/sync` replies this transport reads, each with exactly the
// fields the relay's description requires
// (`crates/sunrise-server/src/api/sync/credential.rs#SessionResponse`,
// `#RefreshResponse`, `crates/sunrise-server/src/api/sync/publish.rs#OpsResponse`).
// A reply missing one, or carrying it as the wrong type, fails the decode and
// is a `TransportError::Protocol` rather than a field read as `""` or `0`
// (#1264). Unknown fields are ignored, as
// `docs/10-cross-cutting/protocol-versioning.md` §6 requires of every sync
// body.
//
// Local rather than `sunrise_relay_client::api::types`: spargen models every
// integer as `i64`, `format: uint64` included, so the generated
// `SessionResponse` would refuse a `capabilities` bitfield with bit 63 set
// and would take a `u32` version as an `i64` to narrow by hand. These carry
// the server's own widths, so serde refuses an out-of-range value in the same
// decode that refuses a missing one.

/// `POST /api/v1/sync/session`'s reply: `HelloAck` plus the session id.
#[derive(serde::Deserialize)]
struct SessionReply {
    session_id: String,
    server_app_v: String,
    wire_proto: u32,
    crypto_suite: u32,
    doc_schema_floor: u32,
    capabilities: u64,
    server_time_ms: u64,
}

/// `POST /api/v1/sync/ops`'s reply: the `Ack`, echoing the batch it acks.
#[derive(serde::Deserialize)]
struct OpsReply {
    batch_id: u64,
    stream_id: String,
    server_first_seen_ms: u64,
}

/// `POST /api/v1/sync/session/refresh`'s reply.
#[derive(serde::Deserialize)]
struct RefreshReply {
    expires_at_ms: u64,
}

#[async_trait]
impl Transport for SseTransport {
    // One arm per frame kind, each of them short. The length is the size of the
    // protocol rather than complexity in any one branch, and splitting it would
    // scatter the mapping this module exists to state in one place.
    #[allow(clippy::too_many_lines)]
    async fn send_frame(&mut self, frame: Vec<u8>) -> Result<(), TransportError> {
        if self.closed {
            return Err(TransportError::Cancelled);
        }
        let (head, payload) = decode_frame(&frame).map_err(|e| protocol(&e))?;

        match head.msg_kind {
            MsgKind::Hello => {
                // `Hello` and `HelloAck` ride plain ciborium rather than the
                // canonical codec every other payload uses — one of the five
                // defects ADR-0023 catalogues, and fixed in place rather than
                // here, so this matches what the driver encodes today.
                let hello: Hello =
                    ciborium::de::from_reader(&payload[..]).map_err(|e| protocol(&e))?;
                let reply = self
                    .call(
                        "POST",
                        "/api/v1/sync/session",
                        Some(serde_json::json!({
                            "client_app_v": hello.client_app_v,
                            "client_platform": hello.client_platform,
                            "wire_proto_supported": hello.wire_proto_supported,
                            "doc_schema_min": hello.doc_schema_min,
                            "doc_schema_max": hello.doc_schema_max,
                            "crypto_suite_supported": hello.crypto_suite_supported,
                            "capabilities": hello.capabilities,
                            "trace": hello.trace,
                        })),
                    )
                    .await?;
                if !reply.status.is_success() {
                    return Err(self.refuse(&reply));
                }
                // A reply missing any field `SessionReply` requires is a failed
                // handshake (#1264). A missing `wire_proto` used to reach
                // negotiation as 0, and a missing `server_time_ms` reached the
                // driver as the epoch. A negotiated version that does not fit a
                // `u32` is refused by the same decode rather than truncated.
                //
                // `session_id` is the one whose absence was once quiet:
                // accepting a reply without it left `self.session` `None` while
                // a `HelloAck` went to the driver as though the handshake had
                // succeeded, so every later `call` went up with no
                // `x-sunrise-session` and the next stream open reported "no
                // sync session: send Hello first" — the wrong cause, because
                // `Hello` *was* sent and *was* acked. The decode refuses the
                // whole reply before anything is remembered from it.
                let parsed: SessionReply =
                    serde_json::from_slice(&reply.bytes).map_err(|e| protocol(&e))?;
                self.session = Some(parsed.session_id);

                let ack = HelloAck {
                    server_app_v: parsed.server_app_v,
                    wire_proto: parsed.wire_proto,
                    crypto_suite: parsed.crypto_suite,
                    doc_schema_floor: parsed.doc_schema_floor,
                    capabilities: parsed.capabilities,
                    server_time_ms: parsed.server_time_ms,
                };
                let mut payload = Vec::new();
                ciborium::ser::into_writer(&ack, &mut payload).map_err(|e| protocol(&e))?;
                self.inbound.push_back(
                    encode_frame(MsgKind::HelloAck, FrameFlags::EMPTY, &payload)
                        .map_err(|e| protocol(&e))?,
                );
            }

            MsgKind::Subscribe => {
                let sub = SubscribePayload::decode(&payload).map_err(|e| protocol(&e))?;
                let streams: Vec<serde_json::Value> = sub
                    .streams
                    .iter()
                    .map(|s| {
                        let mut entry = serde_json::json!({
                            "stream_id": hex::encode(s.stream_id),
                            "cursors": s.cursors.iter().map(cursor_json).collect::<Vec<_>>(),
                        });
                        // A shared Stream is read through its viewer grant
                        // (ADR-0074); an own stream's entry names none, and
                        // carries no `grant` key at all.
                        if let Some(grant) = s.grant {
                            entry["grant"] = serde_json::Value::String(hex::encode(grant));
                        }
                        entry
                    })
                    .collect();
                let reply = self
                    .call(
                        "POST",
                        "/api/v1/sync/subscribe",
                        Some(serde_json::json!({ "streams": streams })),
                    )
                    .await?;
                if !reply.status.is_success() {
                    return Err(self.refuse(&reply));
                }
                // The stream set changed, so the open stream is stale. Dropping
                // it makes the next read reopen against the new set.
                self.events = None;
                self.buf.clear();
                // And the resume point goes with it, which is the load-bearing
                // half. `Last-Event-ID` says "I received everything up to here";
                // the cursors in a `Subscribe` say "I have *applied* everything
                // up to here". Those differ exactly when delivery succeeded and
                // application did not — a dropped frame, a client that restarted
                // mid-batch — and that is precisely when the driver re-sends
                // `Subscribe` to recover. Keeping the id would resume past the
                // ops the cursors are asking for, so the recovery path would
                // silently skip what it exists to fetch. The stricter of the two
                // statements wins, and a client restating its cursors is making
                // the stricter one.
                self.last_event_id = None;
            }

            MsgKind::OpBatch => {
                let batch = OpBatchPayload::decode(&payload).map_err(|e| protocol(&e))?;
                let ops: Vec<String> = batch
                    .ops
                    .iter()
                    .map(|o| base64::engine::general_purpose::STANDARD.encode(o))
                    .collect();
                let reply = self
                    .call(
                        "POST",
                        "/api/v1/sync/ops",
                        Some(serde_json::json!({
                            "stream_id": hex::encode(batch.stream_id),
                            "batch_id": batch.batch_id,
                            "ops": ops,
                        })),
                    )
                    .await?;
                if !reply.status.is_success() {
                    return Err(self.refuse(&reply));
                }
                // An ack with no `server_first_seen_ms` is malformed, not first
                // seen at the epoch (#1264). And an ack whose echo names
                // another batch is no ack of this one: handing it to the driver
                // would retire this batch from the outbox on the strength of a
                // reply about something else.
                let parsed: OpsReply =
                    serde_json::from_slice(&reply.bytes).map_err(|e| protocol(&e))?;
                if parsed.batch_id != batch.batch_id
                    || parsed.stream_id != hex::encode(batch.stream_id)
                {
                    return Err(TransportError::Protocol(format!(
                        "the ack names batch {} on stream {}, not the batch sent",
                        parsed.batch_id, parsed.stream_id
                    )));
                }
                let ack = AckPayload {
                    batch_id: batch.batch_id,
                    stream_id: batch.stream_id,
                    server_first_seen_ms: parsed.server_first_seen_ms,
                };
                let payload = ack.encode().map_err(|e| protocol(&e))?;
                self.inbound.push_back(
                    encode_frame(MsgKind::Ack, FrameFlags::EMPTY, &payload)
                        .map_err(|e| protocol(&e))?,
                );
            }

            MsgKind::RefreshToken => {
                let refresh = RefreshTokenPayload::decode(&payload).map_err(|e| protocol(&e))?;
                let reply = self
                    .call(
                        "POST",
                        "/api/v1/sync/session/refresh",
                        Some(serde_json::json!({ "token": refresh.token })),
                    )
                    .await?;
                if !reply.status.is_success() {
                    return Err(self.refuse(&reply));
                }
                // A missing `expires_at_ms` is malformed rather than 0, which
                // this protocol spells *no deadline* (#1264).
                let parsed: RefreshReply =
                    serde_json::from_slice(&reply.bytes).map_err(|e| protocol(&e))?;
                let ack = RefreshTokenAckPayload {
                    expires_at_ms: parsed.expires_at_ms,
                };
                let payload = ack.encode().map_err(|e| protocol(&e))?;
                self.inbound.push_back(
                    encode_frame(MsgKind::RefreshTokenAck, FrameFlags::EMPTY, &payload)
                        .map_err(|e| protocol(&e))?,
                );
            }

            // The stream keeps itself alive with comments, so a liveness probe
            // needs no round trip: answering locally keeps the driver's
            // ping/pong bookkeeping working with nothing on the wire.
            MsgKind::Ping => {
                self.inbound.push_back(
                    encode_frame(MsgKind::Pong, FrameFlags::EMPTY, &[])
                        .map_err(|e| protocol(&e))?,
                );
            }

            MsgKind::Close => {
                self.closed = true;
                self.events = None;
            }

            other => {
                return Err(TransportError::Protocol(format!(
                    "no operation carries {other:?} upstream"
                )));
            }
        }
        Ok(())
    }

    async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        loop {
            if let Some(frame) = self.inbound.pop_front() {
                return Ok(Some(frame));
            }
            if self.closed {
                return Ok(None);
            }
            if self.events.is_none() {
                self.open_events().await?;
            }

            // Drain what is already buffered before waiting on the socket.
            loop {
                let held = self.buf.len();
                let Some((id, data)) = self.take_event() else {
                    break;
                };
                // An event takes at least its blank line out of `buf`. One
                // that took nothing would come back again forever, and an
                // empty one would spin here without ever reaching the socket,
                // so a reader that made no progress is a protocol error.
                if self.buf.len() == held {
                    return Err(TransportError::Protocol(
                        "the event reader took nothing from the buffer".to_owned(),
                    ));
                }
                if let Some(id) = id {
                    self.last_event_id = Some(id);
                }
                if data.is_empty() {
                    continue;
                }
                let event: serde_json::Value =
                    serde_json::from_str(&data).map_err(|e| protocol(&e))?;
                if let Some(frame) = Self::frame_for(&event)? {
                    return Ok(Some(frame));
                }
            }

            // Unreachable, and kept because `as_mut` has to answer something:
            // the guard above opens the stream when `events` is `None`, and a
            // successful `open_events` assigns it, so control only arrives here
            // with `Some`. The drain loop touches `buf` alone. A mutant that
            // changes what this arm returns therefore survives by construction
            // rather than for want of a test.
            let Some(body) = self.events.as_mut() else {
                return Ok(None);
            };
            match body.frame().await {
                None => {
                    // The relay closed the stream. The driver's reconnect is
                    // what decides whether to come back, so this is a graceful
                    // end rather than an error.
                    self.events = None;
                    return Ok(None);
                }
                Some(Err(e)) => {
                    self.events = None;
                    return Err(TransportError::Unavailable(e.to_string()));
                }
                Some(Ok(chunk)) => {
                    if let Some(data) = chunk.data_ref() {
                        if self.buf.len() + data.len() > MAX_EVENT_BYTES {
                            self.events = None;
                            return Err(TransportError::Protocol(
                                "event exceeded the frame cap without terminating".to_owned(),
                            ));
                        }
                        self.buf.extend_from_slice(data);
                    }
                }
            }
        }
    }

    async fn close(&mut self) -> Result<(), TransportError> {
        self.closed = true;
        self.events = None;
        self.buf.clear();
        Ok(())
    }

    async fn revoke_device(
        &mut self,
        device_id: [u8; 16],
    ) -> Result<RevokeOutcome, TransportError> {
        self.revoke(device_id).await
    }

    async fn reinstate_device(
        &mut self,
        device_id: [u8; 16],
    ) -> Result<ReinstateOutcome, TransportError> {
        self.reinstate(device_id).await
    }

    async fn device_standings(
        &mut self,
        devices: &[[u8; 16]],
    ) -> Result<DeviceStandings, TransportError> {
        self.standings_of(devices).await
    }

    async fn tell_revocation(&mut self, told: &ToldRevocation) -> Result<bool, TransportError> {
        self.revoke_again(told).await
    }

    async fn relay_heads(&mut self, streams: &[[u8; 16]]) -> Result<RelayHeads, TransportError> {
        self.heads_of(streams).await
    }

    async fn blob_init(
        &mut self,
        stream_id: &[u8; 16],
        chunk_count: u32,
        size_bytes: u64,
    ) -> Result<String, TransportError> {
        self.init_blob(stream_id, chunk_count, size_bytes).await
    }

    async fn blob_put_chunk(
        &mut self,
        upload_id: &str,
        chunk_idx: u32,
        bytes: &[u8],
    ) -> Result<(), TransportError> {
        self.put_blob_chunk(upload_id, chunk_idx, bytes).await
    }

    async fn blob_finalize(
        &mut self,
        upload_id: &str,
        ciphertext_hash: &[u8; 32],
        chunk_hashes: &[[u8; 32]],
    ) -> Result<BlobCommit, TransportError> {
        self.finalize_blob(upload_id, ciphertext_hash, chunk_hashes)
            .await
    }

    async fn blob_upload_status(
        &mut self,
        upload_id: &str,
    ) -> Result<Option<Vec<u32>>, TransportError> {
        self.upload_status(upload_id).await
    }

    async fn blob_fetch_chunk(
        &mut self,
        blob_id: &[u8; 16],
        chunk_idx: u32,
        grant: Option<&[u8; 16]>,
    ) -> Result<BlobChunk, TransportError> {
        self.fetch_blob_chunk(blob_id, chunk_idx, grant).await
    }

    async fn blob_delete(
        &mut self,
        blob_id: &[u8; 16],
        removed: &RemovedBlob,
    ) -> Result<BlobRemoval, TransportError> {
        self.delete_blob(blob_id, removed).await
    }

    async fn blob_restore(&mut self, blob_id: &[u8; 16]) -> Result<BlobRestored, TransportError> {
        self.restore_blob(blob_id).await
    }

    async fn blobs_missing(&mut self, blobs: &[[u8; 16]]) -> Result<Vec<[u8; 16]>, TransportError> {
        self.missing_of(blobs).await
    }

    async fn blob_restores_told(&mut self, as_of_ms: Option<u64>) -> Result<u64, TransportError> {
        self.declare_restores_told(as_of_ms).await
    }

    /// Its own connection pool, so a chunk in flight holds up no `/sync`
    /// request, and the same device binding.
    fn blob_channel(&self, bearer: Option<&str>) -> Option<Box<dyn Transport>> {
        let mut channel = Self::connect_with_bearer(&self.base, bearer.or(self.bearer.as_deref()));
        channel.signer.clone_from(&self.signer);
        Some(Box::new(channel))
    }

    async fn snapshot_latest(
        &mut self,
        stream_id: &[u8; 16],
    ) -> Result<Option<SnapshotPin>, TransportError> {
        self.latest_snapshot(stream_id, None).await
    }

    async fn snapshot_latest_granted(
        &mut self,
        stream_id: &[u8; 16],
        grant: &[u8; 16],
    ) -> Result<Option<SnapshotPin>, TransportError> {
        self.latest_snapshot(stream_id, Some(grant)).await
    }

    async fn snapshot_pin(
        &mut self,
        stream_id: &[u8; 16],
        blob_id: &[u8; 16],
        replaces: Option<&[u8; 16]>,
    ) -> Result<SnapshotPinned, TransportError> {
        self.pin_snapshot(stream_id, blob_id, replaces).await
    }

    async fn key_bundle_latest(&mut self) -> Result<Option<KeyBundlePin>, TransportError> {
        self.latest_key_bundle().await
    }

    async fn key_bundle_pin(
        &mut self,
        blob_id: &[u8; 16],
        manifest_digest: &[u8; 32],
        replaces: Option<&[u8; 16]>,
    ) -> Result<KeyBundlePinned, TransportError> {
        self.pin_key_bundle(blob_id, manifest_digest, replaces)
            .await
    }

    async fn identity_chain_latest(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        self.latest_identity_chain().await
    }

    async fn identity_chain_pin(
        &mut self,
        chain: &[u8],
        replaces: Option<&[u8; 32]>,
    ) -> Result<IdentityChainPinned, TransportError> {
        self.pin_identity_chain(chain, replaces).await
    }

    async fn recovery_blob_replace(&mut self, blob: &[u8]) -> Result<(), TransportError> {
        self.replace_recovery_blob(blob).await
    }
}

pub(super) fn cursor_json(c: &CursorEntry) -> serde_json::Value {
    serde_json::json!({
        "device_id": hex::encode(c.device_id),
        "last_applied_seq": c.last_applied_seq,
    })
}
