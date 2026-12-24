---
status: proposed
---

# Backpressure and Quotas

> **Status: proposed. Not yet built; ranked on the roadmap ([`../roadmap.md`](../roadmap.md)).**
> [ADR-0027](../11-adr/0027-v1-self-host-first.md) leaves out per-account
> quotas. This document is the design of record for that work, not a
> description of anything that ships.
>
> **What exists in the tree:** rates, not quotas. The relay rate-limits every
> route per client address and charges per-device budgets — the 50 ops/s below
> among them — refusing with `429 RATE_LIMITED` and `Retry-After`
> ([`../06-server/api.md`](../06-server/api.md) §Rate limits). There is no quota
> accounting, no `Throttle` frame, and no `AUTH_RATE_LIMITED` on the typed
> error surface — [`wire-protocol.md`](./wire-protocol.md) §Error codes lists it
> among the nine names the enum does not contain; the relay's code is
> `RATE_LIMITED`.
>
> **Why it is not built:** quotas presuppose plan tiers, and plan tiers presuppose
> billing; ADR-0027 leaves out all three. What the relay enforces instead is a small set of
> fixed operator constants that need no per-account state: a 2 MiB request body
> (`crates/sunrise-server/src/config/model.rs#default_max_body_bytes`), a 1 MiB
> ciphertext chunk / 4096 chunks / 100 MB blob
> (`crates/sunrise-server/src/api/blobs/mod.rs#MAX_CHUNK_BYTES`,
> `crates/sunrise-server/src/api/blobs/mod.rs#MAX_CHUNK_COUNT`,
> `crates/sunrise-server/src/api/blobs/mod.rs#MAX_BLOB_BYTES`), and 30-day /
> 256 MiB per-channel relay-log retention
> (`crates/sunrise-server/src/relay_log/append.rs#DEFAULT_MAX_AGE_MS`,
> `crates/sunrise-server/src/relay_log/append.rs#DEFAULT_MAX_BYTES`).
>
> **What holds regardless:** the backpressure *shape* below — clients respecting
> a server signal rather than retrying blind — is the design any future limit
> would use. The numbers are not citable from an `accepted` spec.

Sync must not become a denial-of-service vector. The server enforces quotas; clients respect backpressure signals.

## Server-to-client backpressure

If a client outpaces the server's processing, the server sends a `Throttle` control message:

```
Throttle { retry_after_ms, scope: "stream" / "account", reason }
```

Client pauses outbound `OpBatch` sends for `retry_after_ms`, optionally drops compression to lighter mode, and notes the throttle in diagnostics.

## Client-to-server backpressure

If the server is sending more ops than the client can apply (rare but possible during initial sync of a heavy Stream), the client throttles by:

- Slow-acking `OpBatch` (server waits for ack before sending more).
- Optionally requesting a snapshot instead of full op history.

## Quota exceeded behavior

- Local writes still succeed. The user's experience does not degrade.
- The outbox drains to a stop; UI shows "Sync paused: storage limit reached."
- The user is offered: upgrade plan (managed), self-host migration, prune attachments, archive old Streams.
- Pruning attachments drops blobs; the metadata remains; pruning is reversible if the user re-uploads.

## Abuse handling

- A misbehaving (or compromised) client that floods ops gets rate-limited at the connection level after thresholds.
- Per-device signed op-rate has a hard limit of **50 signed ops/sec per device** (averaged over a 10 s window), with the client backing off on refusal. **Built:** `POST /api/v1/sync/ops` charges each batch's op count to the device and refuses with `429 RATE_LIMITED` and `Retry-After` past it; the rate is `[limits] ops_per_sec`, and `srv.ratelimit.rejected` is the log event ([`../06-server/api.md`](../06-server/api.md) §Rate limits).

## Stream-level prioritization

Clients **SHOULD** prioritize foreground-Stream sync. When the outbox has ops for multiple Streams and bandwidth is tight, the client prioritizes:

1. Today-related Streams (where the user is currently focused).
2. Streams with shared peers active (presence indicates someone is waiting).
3. Other Streams.

Implementation: outbound OpBatch order favors the Stream the user is currently viewing. Servers apply no special prioritization. Failure to prioritize is a UX issue, not a correctness issue.

## Push priority

Pushes use APNs/FCM priority tiers. There are exactly **two** tiers, matching [`../06-server/push-notifications.md`](../06-server/push-notifications.md):

| Sunrise tier | APNs | FCM | Web Push |
|---|---|---|---|
| `alert` (block-start reminder, mention hand-off) | `apns-priority: 10`, `apns-push-type: alert` | `priority: high` | `Urgency: high` |
| `silent` (sync wakeup, background re-sync) | `apns-priority: 5`, `apns-push-type: background` | `priority: normal`, `time_to_live: 86400` | `Urgency: normal` |

## Self-host considerations

A self-hosted server runs at the operator's pace. It defaults to *no* per-account quotas but enforces:

- Connection rate limits (anti-DoS).
- Reasonable per-request size caps.
