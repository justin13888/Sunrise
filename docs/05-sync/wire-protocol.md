---
status: accepted
---

# Sync Wire Protocol

A binary, length-prefixed message framing over a reliable byte stream, implemented in `crates/sunrise-wire-protocol/`.

> **Sync is an SSE stream downstream and typed `POST` operations upstream
> ([ADR-0023](../11-adr/0023-sse-sync-transport.md), [`transports.md`](./transports.md)).**
>
> Peers share the **payload types and their canonical CBOR encoding**, along
> with `Hello::negotiate`, the capability bitfield and the frozen fixtures that
> pin them.
>
> The frame header below is not on the wire between them: magic, versions,
> `msg_kind`, flags and length are carried by HTTP framing and SSE event types.
> It exists *inside the client*, because `SseTransport` is the seam — the sync
> driver hands it whole encoded frames and reads whole encoded frames back — and
> in the relay's own storage, which appends the rebuilt `OpBatch` frame verbatim
> and streams those same bytes out again. So the layout below describes real
> bytes, not a wire protocol two peers speak to each other.

## Frame layout

Every frame begins with the protocol-versioning magic prefix per [`../10-cross-cutting/protocol-versioning.md`](../10-cross-cutting/protocol-versioning.md) §3, then a length, flags, and payload:

```
0:2     magic        "SR" (ASCII)
2:3     kind         u8                      ; framing kind = 1 for the wire frame
3:5     version      u16 big-endian          ; wire protocol version (1 in v1)
5:6     msg_kind     u8                      ; the message-kind discriminator (table below)
6:7     flags        u8                      ; bit 0 = compressed (zstd); bits 1-7 reserved, IGNORED on read
7:11    len_prefix   u32 big-endian          ; length of `payload` BEFORE compression (the decompressed length)
11:N    payload      bytes                   ; deterministic CBOR (per §03.6); zstd-compressed iff flag bit 0 set
```

`msg_kind` is the discriminator. Payloads are canonical CBOR (deterministic per [`../03-crypto/data-encryption-format.md`](../03-crypto/data-encryption-format.md) §6).

**`sunrise_cbor::{encode_canonical, decode_canonical}` MUST be the only
encoder/decoder for wire payloads** — not `sunrise_crypto::canonical_cbor`,
which does not exist. The pair is applied by the `canonical_codec!` macro in
`crates/sunrise-wire-protocol/src/payloads.rs`, which gives ten payload types
an `encode`/`decode` pair: `OpBatchPayload`, `AckPayload`, `NackPayload`,
`SubscribePayload`, `CaughtUpPayload`, `BacklogPayload`, `ErrorPayload`, `ClosePayload`,
`RefreshTokenPayload` and `RefreshTokenAckPayload`. `decode_canonical` rejects
non-canonical input and trailing garbage, which is what makes
`CRYPTO_NON_CANONICAL_CBOR` enforceable rather than aspirational.

The rule covers **all** payloads including the handshake. `Hello` and
`HelloAck` are the exception in the tree, not in the contract, and after
[ADR-0023](../11-adr/0023-sse-sync-transport.md) the exception is entirely
client-side: `crates/sunrise-core/src/sync_driver.rs` encodes the `Hello` frame
with `ciborium::ser::into_writer`, and `SseTransport` reads it back with
`ciborium::de::from_reader` and writes the `HelloAck` frame the same way
(`crates/sunrise-sync/src/sse/session.rs#send_frame`). Both bypass the canonicality check
every other payload gets. The server sees neither frame — `POST /sync/session`
takes a typed body and rebuilds a `Hello` from its fields
(`crates/sunrise-server/src/api/sync/credential.rs`) — so the handshake's two hops through
`ciborium` now happen on one side of the wire, between the driver and the
adapter that speaks HTTP for it.

**Closing it is a wire-format change, and it belongs to
[ADR-0023](../11-adr/0023-sse-sync-transport.md)'s transport move.** `Hello`'s
field declaration order is not canonical order — `trace` (5 bytes) and
`capabilities` (12) both sort ahead of `client_app_v` — so routing it through
`encode_canonical` produces *different bytes* for the same value, which would
invalidate the frozen `tests/fixtures/hello/*.cbor` vectors and desynchronise
any client still encoding in declaration order. Since ADR-0023 moves the
handshake off the frame protocol and into a typed `POST /sync/session`, paying
for a format break on a frame that is being retired buys nothing. The nine
payloads that *do* use the canonical codec are now guarded by
`declaration_order_is_canonical_order`, which asserts declaration order already
equals canonical order — and which fails when pointed at `Hello`, which is how
the claim above was checked rather than assumed.

### Frame size limit

A reader **ignores** flag bits it does not define rather than refusing the
frame. Adding a flag is a minor change per
[`../10-cross-cutting/protocol-versioning.md`](../10-cross-cutting/protocol-versioning.md) §6,
and a reader that refused one would make every such addition breaking: every
deployed peer would reject every frame from a newer one over a bit it could
safely have skipped. An unknown message *kind* is still refused — the payload
cannot be interpreted at all — and the difference between the two rules is the
whole rule: ignore what you can safely ignore, refuse what you cannot. A flag a
future version makes load-bearing therefore needs a `WIRE_PROTO_V` bump, not
merely a new bit.

`len_prefix` is the **decompressed** length, not the on-the-wire byte count:
`encode_frame` writes `payload.len()` before compressing, and `decode_frame`
refuses a frame whose decompressed body does not match it exactly
(`PayloadTruncated`). A reader therefore learns the allocation it needs before
it decompresses, which is what makes the bomb check below a bound rather than a
report.

Two separate caps, and they are checked against different quantities
(`crates/sunrise-wire-protocol/src/frame.rs`):

| Cap | Constant | Measured against |
|---|---|---|
| **4 MiB** | `MAX_FRAME_BYTES` | the whole encoded frame — 11-byte header plus the *compressed* body |
| **16 MiB** | `MAX_DECOMPRESSED_BYTES` | `len_prefix`, checked **before** decompression, and the decompressed bytes again after |

Larger payloads are split at the application layer into multiple OpBatches; there is no multi-frame buffering protocol. Over the frame cap is a protocol error: server closes with `PROTOCOL_FRAME_TOO_LARGE`. Over the decompressed cap is `PROTOCOL_DECOMPRESS_BOMB`.

### Compression

Compression is per-frame, optional. Scope is the `payload` only.

- Server SHOULD compress when `payload >= 1 KiB` and zstd level 3 reduces size by ≥ 10%.
- Decompressed size cap: 16 MiB. A frame whose decompressed size exceeds the cap is `PROTOCOL_DECOMPRESS_BOMB`.

**zstd is implemented and never enabled.** `encode_frame` and `decode_frame`
both handle `FrameFlags::ZSTD` and the round trip is unit-tested, but
**no call site outside those tests ever sets the bit** — every `encode_frame`
call in the server, in `SseTransport` and in the sync driver passes
`FrameFlags::EMPTY`. Every frame on the wire today is uncompressed. ADR-0023
retires the flag with the frame header rather than carrying it forward unused,
so the "SHOULD compress" rule above describes a policy no build has ever
executed.

## Message catalog

The OIDC access token is carried as an `Authorization: Bearer …` header on every
sync request — `POST /sync/session` and each operation after it. The server
validates the token before running `Hello::negotiate` and uses `X-Sunrise-Device`
to bind the session to a registered device row. There is no separate Auth
message.

A `?access_token=` query parameter, for browsers that cannot set a header, is
**not implemented**: no route reads one. What keeps it from becoming a logged
bearer if it ever is added is the server's request log
(`crates/sunrise-server/src/api/observe.rs`), which is handed the matched route
rather than the request's URI and so has no query string in reach of it at all.
Treat the parameter as reserved, not available.

### Message kinds (canonical)

```
KIND  NAME                  DIRECTION   PAYLOAD CDDL TAG
0x01  Hello                 C → S       see protocol-versioning §4
0x02  HelloAck              S → C       see protocol-versioning §4
0x03  OpBatch               C ↔ S       OpBatch
0x04  Ack                   S → C       Ack
0x05  Nack                  S → C       Nack
0x06  Subscribe             C → S       Subscribe
0x07  StreamUpdate          S → C       CaughtUp, Backlog (see below)
0x08  SnapshotReq           C → S       SnapshotReq
0x09  SnapshotResp          S → C       SnapshotResp
0x0A  PresenceBeacon        C → S       PresenceBeacon
0x0B  PresenceUpdate        S → C       PresenceUpdate
0x0C  Ping                  C ↔ S       empty
0x0D  Pong                  C ↔ S       empty
0x0E  Error                 S → C       Error
0x0F  Close                 C ↔ S       Close { code: ErrorCode, reason: tstr }
0x12  RefreshToken          C → S       RefreshToken
0x13  RefreshTokenAck       S → C       RefreshTokenAck { expires_at_ms: uint }
```

`0x10` and `0x11` are unassigned. `RefreshToken` takes `0x12` so the original
v1 block `0x01..=0x0F` stays contiguous and a later addition is visibly one.
`MsgKind` in `crates/sunrise-wire-protocol/src/messages.rs` is the authority on
the discriminators; `MsgKind::from_byte` refuses anything not listed.

### Which kinds are live

Defining a kind and handling one are different things, and the gap is
load-bearing for anyone reading the code:

| Kind | Status |
|---|---|
| `Hello`, `HelloAck`, `OpBatch`, `Ack`, `Subscribe`, `Ping`, `Pong`, `Error`, `Close`, `RefreshToken`, `RefreshTokenAck` | Handled end to end. |
| `StreamUpdate` (`0x07`) | Carries `CaughtUpPayload` or `BacklogPayload`, **not** an `OpBatch`. The relay forwards live op frames **verbatim**, so they keep `msg_kind = OpBatch`; `StreamUpdate` is otherwise unused, which is why `CaughtUp` reuses it rather than claiming a fresh discriminator in a fully-allocated kind space. `BacklogPayload` (`{ ops, stream_id }`, #459) shares it and is told apart by shape: a reader decodes it first, since a `CaughtUpPayload` reader ignores the `ops` key and would accept it. |
| `Nack` (`0x05`) | **Reserved.** Defined and typed (`NackPayload`), and **never produced**: no relay route emits it and the client transport never synthesizes it. A refused batch is the relay's HTTP problem response to `POST /api/v1/sync/ops`; the client transport (`SseTransport::send_frame` in `crates/sunrise-sync/src/sse/session.rs`) returns it as `TransportError::Server`, and the driver ends the session and re-sends the batch from the outbox on reconnect. A `429` with a `Retry-After` ends nothing: the driver holds its batches for that long and goes on ([`offline-queue.md`](offline-queue.md) §Backoff). Producing a `Nack` is blocked on the *client*: `sync_driver`'s inbound dispatch (`crates/sunrise-core/src/sync_driver.rs`) treats `Nack` as non-fatal and ignores it, so synthesizing one would turn a refusal the client acts on into one it silently discards. |
| `SnapshotReq` / `SnapshotResp` (`0x08`/`0x09`), `PresenceBeacon` / `PresenceUpdate` (`0x0A`/`0x0B`) | **Reserved and unserved.** Defined, with no payload type and no producer. Since ADR-0023's transport move no frame dispatch runs on the relay: the client transport maps each frame kind to an HTTP operation, and refuses any kind no operation carries with `TransportError::Protocol` before anything leaves the device. The relay never emits the server-to-client kinds, and the driver ignores them if one arrives. |

**The contract.** A kind with no operation behind it MUST be refused with a
typed error naming it, never dropped — silence is the one response a client
cannot act on, because it is also what a dropped frame, an overloaded relay and
a hung task look like. ADR-0023 lists the old relay dispatch's `_ => true` arm
among the five defects it records; the transport move retired that dispatch,
and the client transport's frame-to-operation table is where the rule now
holds. That table ends in a catch-all arm, so adding a kind to `MsgKind`
compiles without placing it; the arm refuses the new kind until an operation
carries it.

**Decision: the reserved kinds stay (Q-C-09, #773).** Wire v1 keeps `Nack`,
`SnapshotReq`, `SnapshotResp`, `PresenceBeacon` and `PresenceUpdate` assigned,
and keeps `NackPayload`. The set of kinds is a serialized format: dropping one
would free its byte for reuse, and a peer built before the drop would read a
reused byte as the old kind. Each stays reserved, so no other message ever takes
its discriminator, and unserved, as the table above says. Serving one is a
feature with its own issue, not an edit of this table: `Nack` needs the driver
to act on it first, and the snapshot and presence kinds need a payload type and
a relay operation.

`RefreshToken` presents a fresh bearer token on an **already open** session. It
is out of band on purpose: a token expires mid-session because that is what
tokens do, and without this frame the only remedy is to close the socket and
renegotiate — dropping the subscription, re-running the handshake, and losing
every op in flight. The server closes with `AUTH_TOKEN_EXPIRED` only when the
client fails to refresh, not merely because time passed.

`RefreshTokenAck` is the positive half of that exchange, and it is gated on
capability bit 8 (`SRV_TOKEN_REFRESH`); a client MUST NOT send `0x12` unless it
saw that bit come back agreed. Without the ack, success is *silence* — and so
is a server too old to know the frame, which calls for the opposite response.
The ack carries `expires_at_ms`, the deadline the server actually adopted:
it can differ from the client's own reading of the token's `exp` by the
server's configured leeway, and the server's is the one that ends the session.
`expires_at_ms = 0` means no deadline, which is what the self-host verifier
issues. A rejected refresh still answers with `Error`, so every outcome —
accepted, rejected, unsupported — is now distinguishable.

`AUTH_TOKEN_EXPIRED` is deliberately distinguishable from `AUTH_TOKEN_INVALID`
and `AUTH_DEVICE_REVOKED`: the first is recoverable by the client on its own,
the other two require the user. A client that cannot tell them apart either
re-prompts every hour or retries forever against a revoked device.

Frames are capped at 4 MiB; if a payload would exceed that, the application splits into multiple OpBatches. There is no multi-frame protocol.

The server **never** sees op contents; it only sees envelopes (which are opaque ciphertext) and routes them.

### Error codes (canonical enum)

`crates/sunrise-error/src/codes.rs` is the enum, and it is the authority — this
list mirrors it and MUST be updated with it. Adding a code is non-breaking;
reusing or removing a code is a breaking change requiring an ADR.

The codes reachable on the sync path:

```
PROTOCOL_BAD_MAGIC              SYNC_PROTOCOL_VERSION_MISMATCH
PROTOCOL_FRAME_TOO_LARGE        SYNC_BATCH_TOO_LARGE
PROTOCOL_DECOMPRESS_BOMB        SYNC_OP_INVALID
CRYPTO_NON_CANONICAL_CBOR       SYNC_STREAM_NOT_FOUND
CRYPTO_SUITE_MISMATCH           SYNC_CURSOR_GAP
AUTH_TOKEN_EXPIRED              SYNC_RESUME_CONFLICT
AUTH_TOKEN_INVALID              DOC_SCHEMA_TOO_OLD
AUTH_DEVICE_REVOKED             CAPABILITY_REQUIRED_MISSING
AUTH_DEVICE_SIG_INVALID         RELAY_GRANT_REVOKED
                                RELAY_STORAGE_UNAVAILABLE
                                FATAL_INTERNAL
```

`AUTH_QUOTA_EXCEEDED` was here until ADR-0027 took per-account quotas out of scope;
it is gone from the enum, its id is burned, and nothing ever emitted it.

Nine names this document used previously are **not** in the enum and MUST NOT be
quoted: `PROTOCOL_VERSION_MISMATCH` (it is `SYNC_PROTOCOL_VERSION_MISMATCH`),
`PROTOCOL_NON_CANONICAL_CBOR` (it is `CRYPTO_NON_CANONICAL_CBOR`),
`SERVER_INTERNAL` (it is `FATAL_INTERNAL`), `SERVER_OVERLOADED`,
`PROTOCOL_INVALID_CBOR`, `PROTOCOL_UNKNOWN_KIND`, `AUTH_RATE_LIMITED`,
`SYNC_OP_DEP_MISSING_TIMEOUT` and `SYNC_NOT_SUBSCRIBED`. An unknown `msg_kind`
maps to `SYNC_OP_INVALID` and every other header failure to
`PROTOCOL_BAD_MAGIC` (`FrameError::as_error_code`).

### Partial OpBatch on disconnect

A batch arrives as one `POST /api/v1/sync/ops`, so a connection that fails mid-request leaves the server with an incomplete body and no handler run at all; nothing is persisted. The relay never *applies* anything — it rebuilds the `OpBatch` frame from the request's base64 op envelopes, reads `stream_id` and the cleartext per-device heads out of it, appends the frame bytes verbatim to the durable relay log, and only then acks (`ops` in `crates/sunrise-server/src/api/sync/publish.rs`; the `handle_op_batch` this once named went with the socket in ADR-0023). A storage failure answers `503` with nothing acked. Durable-before-ack is deliberate: the client drops an acked batch from its outbox, so acking an uncommitted batch would lose it on both sides at once.

Client-side: an outbound OpBatch is held in the persistent outbox until the server acks it (`Ack { batch_id, stream_id, server_first_seen_ms }`). On reconnect, unacked batches are re-sent. There is no `applied_seq_range` on the wire — the client learns nothing about server-side sequencing from an `Ack` beyond "this batch landed".

`batch_id` is an **ack correlator, not an idempotency key**. The client's counter is per session — `sync_driver.rs` initialises it inside `session()` — so every reconnect restarts it at 1, and two different batches from two sessions share a number routinely. A server keyed on `(account, device, batch_id)` would therefore drop the second session's first batch *while acking it*, and an acked batch is deleted from the outbox: the op would be gone from both sides at once.

The relay dedups on the **content** of a batch's ops instead: a domain-separated BLAKE3 over the op count and each op's length and bytes, scoped to `(account, stream)` and remembered exactly as long as the frame it named survives retention. A batch already in that window is not stored and not fanned out again, and is answered with a `200` carrying the **original** `server_first_seen_ms` — the field says "first seen", and a re-send is the only thing a client that lost an ack can do. An empty batch is exempt: it carries no content to be the same as, so three empty batches are three events.

The key is the **whole batch**, which bounds what "already seen" can mean. Two of the three re-send shapes are covered: a retransmit inside a session replays the encoded frame verbatim, and a reconnect that adds nothing to the outbox re-sends the same ops. An **active** client is not. The client batches every unacked op for a stream into frames of at most 1 MiB, cut from the front of the queue each time (`Core::sync_outbox_grouped`, `sync_driver/send_queue.rs#in_batches`), so a user who edits between a lost `Ack` and the reconnect makes session 2 send `[O1, O2]` where session 1 sent `[O1]`. Those are two different batches by content: the second is stored, and `O1` lands twice. Re-applying it is harmless — ops are idempotent — but the relay pays the disk and fan-out cost. **This is the stated guarantee, not a pending shortfall.** The relay dedups a re-sent batch when the re-send carries exactly the ops the first attempt carried; a re-partitioned re-send is accepted, stored and fanned out again. It is not a correctness event — the receiver's `op_id` dedup below is what correctness rests on — and its cost is bounded by the unacked depth at the moment the ack was lost, and by retention thereafter. A per-op relay key was considered and rejected: the relay stores frames rather than ops, so saving the disk would mean filtering an op out of a batch and re-deriving its heads, and a per-op table would need its own tie to retention, because forgetting an op id is precisely what lets a legitimate replay through. If the case is ever measured to matter, the cheaper fix is client-side — persist the partition in the outbox so a reconnect re-sends the same ops the lost ack covered, which the existing batch key then catches exactly. See [ADR-0033](../11-adr/0033-relay-batch-dedup-is-whole-batch.md) for the argument and for what would reopen it.

Relay dedup sits on top of the **receiver's**, which is the one correctness rests on and whose key is the **`op_id`**: applying an op is an `INSERT OR IGNORE` into `ops` (`OpLog::insert`, `crates/sunrise-storage/src/oplog.rs`), which the receive path calls and then gates on `tx.changes() == 0` (`applied` in `crates/sunrise-core/src/engine/sync.rs`), so a second copy materializes nothing and raises no event. For received ops the op id is derived from exactly `(stream_id, device_id, seq)` (`remote_op_id`); a locally authored op carries a random ULID. The two constraints are independent and both load-bearing: the primary key dedups a re-received remote op, and `UNIQUE(stream_id, device_id, seq)` is what drops a device's own history when the relay hands it back on reconnect. That is why the uncovered re-send shape above costs disk and fan-out rather than correctness.

### OpBatch and Ack payloads

The authority is `crates/sunrise-wire-protocol/src/payloads.rs`. Fields are
declared in canonical map-key order (key length, then bytewise), so an
independent canonical encoder reproduces the same bytes.

```cddl
OpBatch = {
  ops:       [* bstr],   ; opaque OpEnvelope bytes, one CBOR byte string each
  batch_id:  uint,       ; client-generated correlation id for the batch
  stream_id: bstr .size 16,
}

Ack = {
  batch_id:             uint,           ; echoes the acked batch
  stream_id:            bstr .size 16,
  server_first_seen_ms: uint,
}
```

Three differences from what this section used to claim, all of them
consequential:

- **`batch_id` is a `uint`, not a `bstr`.** It is not a ULID; the client mints
  a `u64` correlation id — see above for what is and is not deduped.
- **`ops` is a flat array of byte strings**, not an array of maps. There is no
  per-op `server_first_seen_ms` on the wire.
- **`stream_id` is present on both payloads.** A batch targets exactly one
  stream, which is what lets the relay route and cursor-filter without opening
  an envelope.

### Server timestamp annotation

When the server first sees a batch it stamps `server_first_seen_ms =
relay_clock` (`crates/sunrise-server/src/api/sync/publish.rs:129,246`). This is **not** part
of the signed envelope, and it rides on the `Ack` — **once per batch**, not once
per op.

It is **advisory only**: a per-batch timestamp a client may use for a clock-skew
UI hint. It MUST NOT influence merge order, Merkle fold order, or whether an op
is accepted — the fold order lost its clamp under
[ADR-0027](../11-adr/0027-v1-self-host-first.md) precisely because a relay input
into it was a hole (see
[`../03-crypto/audit-and-tamper-evidence.md`](../03-crypto/audit-and-tamper-evidence.md)
§Per-Stream Merkle root). No client persists it today: `crates/sunrise-sync/src/sse/session.rs:160#send_frame`
parses it onto the synthesized `Ack` frame and nothing downstream reads it.

## Connection lifecycle

Five typed operations, one of them a stream — four `POST`s and a `GET`, all
under `/api/v1/` and all in `crates/sunrise-server/src/api/sync/`. There is no
upgrade and no handshake frame on the wire; the exchange below is what replaced
them under [ADR-0023](../11-adr/0023-sse-sync-transport.md).

[`../06-server/api.md`](../06-server/api.md) is where the OpenAPI description
lives and is authoritative for the exact request and response shapes; this
section owns the order they happen in and why, which a generated reference does
not carry. The path is named there and nowhere else, so a move cannot leave two
documents disagreeing about it.

```
POST /sync/session          Authorization: Bearer <oidc_jwt>
                            X-Sunrise-Device, X-Sunrise-Device-Sig, Date
  → 201 { session_id, server_app_v, wire_proto, crypto_suite,
          doc_schema_floor, capabilities, server_time_ms }
        Location: /api/v1/sync/events         ← Hello::negotiate, unchanged
  → 401, or 400 carrying the negotiation refusal's own code:
    SYNC_PROTOCOL_VERSION_MISMATCH, CRYPTO_SUITE_MISMATCH,
    DOC_SCHEMA_TOO_OLD or CAPABILITY_REQUIRED_MISSING

POST /sync/subscribe        X-Sunrise-Session: <session_id>
  { streams: [ { stream_id, cursors: [ { device_id, last_applied_seq } ],
                 grant? } ] }
  → 204. Replaces the session's stream set; takes effect on the next
    GET /sync/events.
  → 403 RELAY_GRANT_REVOKED where an entry's grant is not in force; the
    whole set is refused and the session keeps the set it had.
    `grant` is a viewer grant's id, 32 lowercase hex (ADR-0074): the entry
    is then another account's Stream shared with this one, read from the
    owner's channel. The `Subscribe` frame's entry carries it as the
    optional 16-byte `grant`, first in canonical key order and absent for
    one of the account's own streams.

GET  /sync/events           X-Sunrise-Session, optional Last-Event-ID
  → 400 `SYNC_RESUME_CONFLICT` where a non-zero Last-Event-ID is presented on
    the first stream after a Subscribe; see below
  ← data: {"kind":"gap", …}        only where the cursor predates retention,
                                   always before that stream's replay
  ← data: {"kind":"ops", …}        retained frames, replayed verbatim, each
                                   event carrying `id: <resume position>`;
                                   after the first, {"kind":"backlog", …}
                                   with the ops the rest will send
  ← data: {"kind":"caught_up", …}  per stream, once its backlog is drained
  ← data: {"kind":"ops", …}        live frames as peers publish them, each
                                   carrying `id: <resume position>` too
  ← : sunrise                      sent after 15 s of silence, not on a
                                   15 s interval: see below
  ← data: {"kind":"closed", …}     terminal; the body ends after it

POST /sync/ops              X-Sunrise-Session
  { stream_id, batch_id, ops: [ base64 OpEnvelope, … ] }
  → 200 { batch_id, stream_id, server_first_seen_ms }   ← the Ack

POST /sync/session/refresh  X-Sunrise-Session
  { token }  → 200 { expires_at_ms }
```

The event kind is a field of the JSON `data:` payload, not the SSE `event:`
name, and `SseTransport` drops comments before they reach the driver rather
than modelling them as a frame.

The `: sunrise` comment is what replaced `Ping`/`Pong`, and it is an **idle
timer, not an interval**: every emitted event restarts the 15 s countdown
(`KEEP_ALIVE_SECS`, `crates/sunrise-server/src/api/sync/stream.rs`), so a stream
delivering ops continuously sends no comment at all. A conformance test or a
proxy healthcheck that expects one within every 15 s window will fail against a
correct server; what the server promises is that a *silent* stream produces one
within 15 s.

Every operation carries the bearer and, where `require_device_sig` is on, the
[ADR-0022](../11-adr/0022-device-signature-canonical-json.md) device binding —
`GET /sync/events` included, signed over the request parts because it has no
body. The binding is **three** headers, not two: `X-Sunrise-Device`,
`X-Sunrise-Device-Sig` and `Date`, the last of them inside the signature so it
cannot be adjusted in flight. `DeviceSig` declares all three
(`crates/sunrise-server/src/api/signed.rs`) and a binding offered without `Date`
is refused with `AUTH_DEVICE_SIG_INVALID`, so sending only the two
`X-Sunrise-` headers earns a `401` rather than an unsigned-but-accepted
request. The stream is the one long-lived thing on the surface, so it re-checks on
a `device_recheck_ms` timer what every other route checks per request: the
session's deadline and the device's active row. It emits `closed` with
`AUTH_TOKEN_EXPIRED` or `AUTH_DEVICE_REVOKED` rather than outliving either.
`RELAY_STORAGE_UNAVAILABLE` is the third close reason — a durable-log read that
failed — and it is deliberately **not** followed by `caught_up`, because a
client would record a completeness it has no basis for. The fourth is
`SYNC_NETWORK_UNAVAILABLE` with reason `relay is shutting down`: a relay that
received `SIGTERM` ends every open stream with it so its drain is not held open
by responses that never finish (`docs/06-server/self-hosting.md`). It reuses a
catalogued retryable code rather than minting one, because a client reads a
close code it does not know as terminal. A session whose
credential is about to lapse renews it with `POST /sync/session/refresh`, which
must name the same principal and the same device; the open stream keeps running.

The reference client (`crates/sunrise-core/src/sync_driver.rs`) tells the
close reasons apart by the code's `retryable` flag in the error catalogue, which
keeps the `RefreshToken` section's distinction: `AUTH_TOKEN_EXPIRED`,
`RELAY_STORAGE_UNAVAILABLE` and `SYNC_NETWORK_UNAVAILABLE` reconnect on the
backoff schedule, and
`AUTH_DEVICE_REVOKED`, `AUTH_TOKEN_INVALID` or a code it cannot read moves it to
`SyncState::Stopped`, where it makes no further attempt until the credential is
replaced or the app restarts. A refused
`GET /sync/events` is not a close — its code may be derived from an HTTP status
— so the client logs the relay's code and reconnects as it does for a drop.

**The resume position is per stream.** Replayed and live `ops` events carry a
position built from the relay's durable `relay_frames.id`, the same number on
every relay node (ADR-0062 §2). That id is one sequence across every channel,
so one number cannot say where each stream of a session got to: a session
replayed stream A's frames 1, 5, 9 and then stream B's 2, 3, which dropped
after 9, would resume B past the two frames it never received
([ADR-0023's third amendment](../11-adr/0023-sse-sync-transport.md#amendment-2026-11-a-resume-position-per-stream)).
The `id:` is therefore:

| Session subscribed to | `id:` |
|---|---|
| one stream | that frame's `relay_frames.id`, in decimal |
| two or more streams | `<set>:<i>=<id>[,<i>=<id>…]` |

`<set>` is 16 lowercase hex characters naming the session's stream set — the
first 8 bytes of a BLAKE3 key derivation, context
`sunrise sync resume stream set`, over the stream ids in `Subscribe` order —
and each `<i>=<id>` is a stream's zero-based index in that list with the
highest `relay_frames.id` of it the client has been sent. A stream with no pair
has had nothing sent since the `Subscribe`. The position is opaque to a client:
it presents the last one it saw, verbatim
(`crates/sunrise-server/src/api/sync/resume.rs` holds the grammar).

**A non-zero position takes precedence over the cursors for frame selection,
stream by stream.** A reconnect resumes each stream after its own id instead of
replaying the retained backlog from the start. Where it does, the cursors stop
selecting anything for that stream: `relay_replay_after` sends every frame with
`id > after_id` and never consults `covered(&heads, cursors)` at all
(`crates/sunrise-server/src/relay_log/replay.rs`, whose own rustdoc states the
precedence). A stream the position names no id for — and every stream of a
first connection — replays what the cursors do not cover. So does every stream
where the position cannot be applied: a set name that is not the session's
current set, an index outside it, or a bare id presented to a session with two
or more streams. Each of those over-delivers to the op-log gate rather than
skipping.

**Cursor gaps are reported either way.** The `relay_evicted` watermark check runs
on the cursors regardless of `after_id`, so a resumed stream still learns that
ops it never received have aged out.

The two statements are not interchangeable, which is why the precedence matters:
`Last-Event-ID` says "I *received* everything up to here", a `Subscribe` cursor
says "I have *applied* everything up to here", and they diverge exactly when
delivery succeeded and application did not — a dropped frame, a client that
restarted mid-batch. That is precisely when a client re-sends `Subscribe` to
recover, and selecting on the id there would skip the very frames the cursors
asked for.

**So the server refuses the pair rather than choosing between them.** A
non-zero `Last-Event-ID` presented on the **first `GET /sync/events` after a
`POST /sync/subscribe`** is answered with `400 SYNC_RESUME_CONFLICT` and no
stream. The recovery is to reopen without the id, which replays what the
cursors do not cover. A `Last-Event-ID` of `0` is not a resume point —
`relay_replay_after` already reads it as a first connection — so it is served
like any other first stream.

An ordinary reconnect is untouched: a stream that follows **another stream** of
the same session, with no `Subscribe` in between, still resumes on its id and
still gets id-only selection. That is the case resumption exists for, and it is
the only case in which a client legitimately holds an id — ids are minted by a
stream, so a client that has not been served one has nothing to resume from.

The order this enforces is what `SseTransport` already does: it clears
`last_event_id` whenever it sends `Subscribe`
(`crates/sunrise-sync/src/sse/session.rs`). What changed is that the invariant is now a
property of the relay rather than of one client's source. A third-party client
that keeps the id across a recovery `Subscribe` used to silently under-receive;
it now gets a code it can act on.

**Why not union the two filters.** Sending a frame that is past the id *or* not
covered by the cursors would also be safe, and it was rejected because the
cursors only advance when the client sends a **new** `Subscribe`. A client that
resumes correctly for a week on `Last-Event-ID` alone would have every frame
since its last `Subscribe` replayed on every reconnect — which is not
resumption. Refusing the ambiguous pair costs one round trip to a client that
gets the order wrong and nothing at all to one that gets it right.

Replay and live fan-out carry the **same** frame bytes: the relay republishes
retained and live frames byte-for-byte, so a client cannot tell them apart from
the frame and does not need to. `caught_up` is the only boundary marker, and it
is per-stream.

`backlog` (#459) is a count, not a boundary: `{ stream_id, ops }`, the ops in
the retained frames this stream open will still replay after the first one,
summed from the frames the relay has already read, so it follows the cursors
and the resume id exactly. It is what lets a restore show "n of N". It follows
the first frame rather than leading the replay so it never delays one: a
client that reopens its stream faster than one slow frame arrives (every
`Subscribe` reopens it) still makes progress on each reopen, which a leading
statement would starve. A stream with nothing to replay gets none, since zero
adds nothing to a total. It is additive: a client that predates
it drops an event kind it does not know (`SseTransport::frame_for`), and a
client facing a relay that predates it has no total, only a count. The reference
driver keeps it per stream in `SyncStatus::replay_remaining`, replaces it each
time the relay states it again (every `Subscribe` reopens the stream), counts it
down as replayed batches arrive, and zeroes it at `caught_up`.

## Cursors

A device maintains, per (Stream, device_id) pair, a cursor `n` meaning **"I have applied every op through `seq` n, with no holes."** On reconnect, it sends these cursors in `Subscribe`; the server replies with everything after.

### A cursor is a contiguous prefix, not a high-water mark

This is a correctness invariant, not an implementation detail, and it is the single easiest thing to get wrong here.

Ops genuinely do arrive out of order: a dropped frame followed by a later one leaves the op log holding seqs `{1, 3}`. A cursor defined as `MAX(seq)` over what has been applied would then claim `3` while `2` is still missing. Defined as a contiguous prefix, it correctly claims `1`.

The distinction is invisible for as long as the relay ignores cursors and replays its whole ring — every hole refills on the next reconnect by accident. It stops being free the moment the relay honours cursors (the filtering described above): a max-based cursor of `3` makes the relay skip the frame carrying `2` on *every* subsequent subscribe, so the hole never refills and nothing ever notices. Cursor filtering and prefix semantics have to land together — filtering alone converts an accidental, self-healing data-loss window into a permanent and silent one.

Two consequences follow, and both are load-bearing:

- **Compute the prefix from the op log; never track it incrementally.** A counter advanced at apply time can drift from what was actually applied. Derived from the log it cannot, and because op rows are only ever inserted it can only grow.
- **A device's own ops advance its own cursor.** A device has certainly applied what it authored. Omitting them means every `Subscribe` claims nothing about the sending device, and a cursor-filtering relay hands a device its entire own history back on every reconnect.

Under-claiming is always safe — it costs one idempotent re-apply. Over-claiming is data loss. When in doubt, claim less. The one place it goes on past a hole is where the op above has been held for 37 days, longer than the relay keeps one ([ADR-0086](../11-adr/0086-a-device-gives-a-relay-back-what-it-lost.md) §9).

The relay reads each retained frame's per-device `(device_id, max_seq)` from the op envelope's **cleartext routing header** — fields 2/3/4, which are signed and AEAD-associated but not secret. Reading them is in scope; reading op *contents* is not, and remains an explicit non-responsibility ([`../06-server/overview.md`](../06-server/overview.md)).

Filtering is one-sided: a frame is skipped only when *every* device head in it is at or below the subscriber's cursor. A frame whose header the relay cannot read is always replayed. Over-delivery costs the client one idempotent no-op; under-delivery is data loss.

### Cursor gaps

Replay is served from the relay's **durable** op log, bounded per channel by age (30 days) and size (256 MiB) — see [`../06-server/relay-and-blob-storage.md`](../06-server/relay-and-blob-storage.md). The in-memory ring in front of it is live fan-out only, so passing *its* bound costs nothing and a relay restart loses no history. When durable retention deletes a frame, the channel raises an `evicted_through` watermark for each device it carried. A subscriber whose cursor for such a device is **below** that watermark is missing ops the relay can no longer produce, and receives:

```
Error { code: "SYNC_CURSOR_GAP", reason: "…device <h> cursor N < evicted_through M…", stream_id }
```

before the (partial) replay and before `CaughtUp`, so a client cannot read "caught up" as "complete". This is recoverable but not *retryable*: re-sending the same `Subscribe` will never produce the missing ops. The client catches the stream up from its snapshot record instead (below).

`stream_id` is optional on `ErrorPayload` (key 9 in canonical order, after
`code` and `reason`): written only when set, and read as absent when missing, so
an `Error` that names no stream is the payload it always was. The relay's SSE
`gap` event already names the stream, and the SSE transport carries it into the
frame the driver reads.

Being caught up past everything evicted is **not** a gap — otherwise every healthy long-lived session would be told to resync each time retention turned over. Watermarks are durable, so a restart no longer resets them: a fresh relay reports exactly the gaps that are real. (While they lived only in memory, a restart cleared frames and watermarks together and the relay reported *no* gap at all — telling a returning device it was complete when it was not.)

A client that receives this must not treat the following `CaughtUp` as completeness. The reference client first fetches the stream's pinned snapshot record and applies it, then re-subscribes from the cursors it set; only if no record covers the gap does it latch a degraded sync state. It then does not report `Live` until the gap closes: a record that covers it is pinned, or a later replay reports no gap ([`overview.md`](./overview.md) §`Degraded`).

## Backfill from snapshot

Built, and not over the frame protocol
([ADR-0068](../11-adr/0068-a-streams-snapshot-travels-as-a-pinned-blob.md)). A
stream's snapshot record outgrows a 4 MiB frame past a few thousand tasks, so the
compactor uploads it as a blob and pins it with
`PUT /api/v1/snapshots/{stream_id}`, and a device told `SYNC_CURSOR_GAP` reads
it with `GET /api/v1/snapshots/{stream_id}` and `GET /api/v1/blobs/{blob_id}`
([`../06-server/api.md`](../06-server/api.md) §Stream snapshots;
[`../04-storage/compaction.md`](../04-storage/compaction.md) §Transport). Applying
it raises the stream's cursors to the record's frontier, and the re-subscribe
that follows replays only what lies above it. `SnapshotReq`/`SnapshotResp`
(`0x08`/`0x09`) keep their discriminators and nothing else.

A record sealed under a key the device does not hold waits. Where the device
holds the identity's `ID_D_priv` (one restored from the recovery code), it
reads the account's key bundle with `GET /api/v1/accounts/me/key_bundle` and
the blob it names, absorbs the keys, and retries the record
([ADR-0069](../11-adr/0069-the-accounts-keys-travel-as-an-identity-sealed-bundle.md)).

A gap on a Stream another account shared with this one, which the session
reads through its viewer grant, is the share's replica's. The client reads the
owner's pinned record with `GET /api/v1/snapshots/{stream_id}?grant=` and its
blob with `GET /api/v1/blobs/{blob_id}?grant=`, the grant in 32 lowercase hex
and signed with the path, and applies it in the replica under the share's
writer certs and held keys (`Core::apply_shared_snapshot`,
[`../03-crypto/sharing-with-others.md`](../03-crypto/sharing-with-others.md)).
A gap no record covers is said (`sync.share.gap`) and never latches the
account's own sync state.

## Atomic batches

`OpBatch` may carry multiple ops, and a batch is the unit of *relay durability*
and of *acknowledgement*: the relay appends the whole frame or none of it, and
one `Ack` covers one batch.

**It is not, today, the unit of application.** The receiving client's driver
decodes an inbound `OpBatch` and calls `Core::apply_remote` **once per
envelope**, each in its own vault transaction
(`crates/sunrise-core/src/sync_driver.rs`), so a batch can be half-applied if
the process dies mid-loop. Every apply is idempotent and
merges deterministically, so the surviving state converges. Ops written as one
group ([ADR-0065](../11-adr/0065-copy-on-write-entity-versions.md)) are applied
together; a batch as such is not.

Transactional all-or-nothing application remains the intended contract for
multi-op user actions (move task across streams = delete + create, must arrive
together). Until `apply_remote` grows a batch entry point, do not rely on it.

## Ordering guarantees on the wire

The server preserves the order in which it received ops from a given originating device. Receivers see ops from device D in D's emission order; cross-device order is not guaranteed (and the merge rule does not need it — the LWW key is carried on the op, not implied by arrival order).

## Versioning

The wire protocol is pinned at **v1**, but **in-band negotiation exists and is the mechanism that enforces the pin.** `Hello::negotiate` in `crates/sunrise-wire-protocol/src/negotiation.rs` takes the client's `wire_proto_supported`, `crypto_suite_supported`, `doc_schema_max` and capability bitfield against the server's own sets, picks `max(intersection(…))` for wire proto and crypto suite, and returns the `HelloAck` — or a `NegotiationError` the server surfaces as a typed `Error` before closing. The rules and their error codes are specified in [`../10-cross-cutting/protocol-versioning.md`](../10-cross-cutting/protocol-versioning.md) §4, and every failure path has a frozen fixture (below).

With one version on each side the intersection is trivially `{1}`, which is why the pin holds without any coordination — not because negotiation is absent. A new wire protocol version is added alongside the old one, not in place of it: both sides advertise both for an overlap window, so the intersection is never empty for a supported build ([`../06-server/overview.md`](../06-server/overview.md) §Versioning, [`../10-cross-cutting/protocol-versioning.md`](../10-cross-cutting/protocol-versioning.md)). An empty intersection (e.g. a self-hoster running an older binary) returns a clean `Error { code: "SYNC_PROTOCOL_VERSION_MISMATCH" }` then `Close`, and the client surfaces "please update Sunrise (client or server)."

### Frozen fixtures

The negotiation surface is byte-pinned. `tests/fixtures/` at the **workspace
root** — not under the crate — holds `hello/v1.cbor`, `hello/ack_v1.cbor`, and
one fixture per negotiation error path (`version-mismatch/wire-mismatch.cbor`,
`crypto-mismatch.cbor`, `doc-schema-too-old.cbor`, `capability-missing.cbor`).
`crates/sunrise-wire-protocol/tests/version_fixtures.rs` decodes the **fixture**
and asserts the error it produces, rather than round-tripping a freshly built
value; the directory sits at the root because `sunrise-crypto` reads the
forward-compat envelope from the same place. Regeneration is behind
`SUNRISE_REGEN_FIXTURES=1`, so drift fails a test instead of being absorbed by
the next `cargo test`. A failure there is not a test bug — it means a
byte-visible change landed in the v1 wire protocol, and per
[`../10-cross-cutting/protocol-versioning.md`](../10-cross-cutting/protocol-versioning.md) §12
that needs an ADR.

## Security at the protocol layer

- Wrapped in TLS 1.3.
- Connection auth is an OIDC bearer token, presented as `Authorization: Bearer …` and validated on **every** operation — session open, subscribe, ops, refresh and the event stream — and re-checked on a timer inside an open stream; see [`../06-server/auth.md`](../06-server/auth.md).
- Op envelopes are independently authenticated (signed by the originating device's `D_S_priv`) and encrypted at the application layer. Protocol-layer auth is for connection access only; content trust comes from the envelope signatures, which the server cannot forge regardless of token compromise.

## Self-host vs managed

The protocol is identical. Self-host operators may disable certain endpoints (push, sharing) by configuration; clients query capabilities at handshake.

## Error model

Errors are *terminal* (server sends `Error` then `Close`) or *recoverable* (server sends `Error` for a specific Subscribe but keeps the connection open). A client that reconnects after either does so on the one retry policy this system has, stated once in [`offline-queue.md`](./offline-queue.md) §Backoff: five jittered delays of 100, 200, 400, 800 and 1600 ms, then a flat 30 s, then the cycle again, forever. Earlier revisions of this line published a second set of numbers (start 500 ms, cap 60 s) that matched no code; there is one policy, in `crates/sunrise-sync/src/backoff.rs`, and duplicating its constants here is how the two drifted apart.
