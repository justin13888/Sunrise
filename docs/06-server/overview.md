---
status: accepted
---

# Server — Overview

The Sunrise server is a thin, untrusted-for-content relay. It is an open-source single binary plus optional dependencies.

> **Implementation status.** What `crates/sunrise-server` builds today is the
> self-host single-binary shape — `rusqlite` against one SQLite file (`store/`)
> and blobs on the local filesystem (`sunrise_private_file::BlobStore`) — and, as an
> opt-in, several relay nodes over one Postgres database (`store/postgres/`,
> `tokio-postgres`; [ADR-0062](../11-adr/0062-relay-scale-out-storage-seam.md),
> [`self-hosting.md`](./self-hosting.md) §Several nodes over Postgres), and blobs
> on an S3-compatible object store (`blob/s3/`, signed requests over the
> `hyper` client; §Blobs on an object store). There is **no** Redis or external
> pub/sub and no AWS SDK — no `aws-sdk-s3` appears in any `Cargo.toml`; the
> nodes' fan-out is Postgres `LISTEN/NOTIFY` — and push delivery is
> APNs only, over the `hyper` client already in the tree
> ([`push-notifications.md`](./push-notifications.md)). The managed and scale-out sections below are design targets;
> each unbuilt piece is marked. Two accepted ADRs moved this document's ground
> and both have landed:
> [ADR-0021](../11-adr/0021-kynos-openapi-server.md) replaced the hand-written
> `axum` routing with `kynos` and a generated, authoritative OpenAPI 3.2
> document, and [ADR-0023](../11-adr/0023-sse-sync-transport.md) replaced the
> `/sync` WebSocket with SSE downstream plus typed `POST` upstream. Neither
> `axum` nor `tokio-tungstenite` resolves in `Cargo.lock` any more.

## Responsibilities (recap)

| Responsibility | Spec |
|---|---|
| Authenticate sync connections | [`auth.md`](./auth.md) |
| Relay encrypted ops to peer devices and shared identities | [`relay-and-blob-storage.md`](./relay-and-blob-storage.md) |
| Store encrypted op log + blobs durably | [`relay-and-blob-storage.md`](./relay-and-blob-storage.md) |
| Wake devices via push when ops arrive while they're offline — APNs only | [`push-notifications.md`](./push-notifications.md) |
| Handle account lifecycle — create, fetch and replace the recovery blob, delete after a grace period | [`api.md`](./api.md), [`auth.md`](./auth.md) |
| Enforce fixed operator limits — request body size, blob chunk/count/size ceilings, relay-log retention | [`api.md`](./api.md), [`relay-and-blob-storage.md`](./relay-and-blob-storage.md) |

## Non-responsibilities

- Read content. The relay does parse each op envelope's **cleartext routing header** (`stream_id`, `device_id`, `seq`) so it can filter a replay against a subscriber's cursors, and it stores the envelope bytes durably. Neither is a step toward reading content: the ciphertext field is never touched, and the bytes it stores are the bytes it already relays. See [`relay-and-blob-storage.md`](./relay-and-blob-storage.md).
- Run business logic on content.
- Generate human-readable notifications.
- Run third-party integrations (Google Calendar OAuth flows happen on-device; the integration runs there).
- Federation between servers (out of scope).

## Process model

A single server binary (`sunrise-server`) listens on one public socket
(`[server] listen`, default `127.0.0.1:8443`), serving:

- The sync surface under `/api/v1/sync/` — `session`, `subscribe`, `ops` and
  `session/refresh` as typed `POST`s, and `events` as the `text/event-stream`
  fan-out ([ADR-0023](../11-adr/0023-sse-sync-transport.md)). The binary
  terminates no TLS of its own; a `[tls]` config block is rejected by the
  parser, so `https://` means a reverse proxy in front.
- The rest of `/api/v1/` — account lifecycle, devices, blobs, push-token
  registration, `meta`, `health`.
- `/metrics` — Prometheus text exposition, mounted only when the listener is
  loopback; a public bind serves `404` there and logs
  `srv.start.metrics_withheld`.

`[server] operator_listen` adds a second listener with readiness (`/ready`) and
`/metrics` on it, for the operator alone.

There is no admin HTTP surface: nothing under `/api/v1/admin/` is routed.

Stateless except for:

- One SQLite database (`rusqlite`), holding accounts, devices, push tokens
  **and** the durable relay op log; or, with `[storage] backend = "postgres"`,
  one Postgres database holding the same and the sync sessions and rate
  limits several nodes share.
- A local-filesystem blob root (`ServerConfig::blob_root`). There is no object
  store.
- No Redis, and no presence/session cache of any kind.

## Languages / frameworks

| Layer | Choice | Built |
|---|---|---|
| Server core | Rust, `kynos` over `hyper` ([ADR-0021](../11-adr/0021-kynos-openapi-server.md)); the sync stream is `kynos::response::stream::sse`, and the routing, the security schemes and the OpenAPI 3.2 document all come off the handlers | yes |
| DB access | `rusqlite` (workspace feature set `bundled-sqlcipher`, `blob`, `trace`); `tokio-postgres` with a `deadpool-postgres` pool for the opt-in Postgres backend | yes |
| Object storage | `sunrise_private_file::BlobStore` — chunk files on the local filesystem | yes |
| Push | `push::PushProvider` trait; `push::ApnsProvider` (HTTP/2, `.p8` provider tokens) behind the `push::Dispatcher` queue. FCM and Web Push are not built | APNs only |
| HTTPS client (JWKS/discovery, APNs) | `hyper` + `hyper-rustls` | yes |
| Containerization | OCI image on a `debian:<suite>-slim` runtime base (`Dockerfile`) | yes |

The relay has **no direct** dependency on `sunrise-crypto`. It reaches the crate
transitively through `sunrise-pairing` alone, and never calls it. It does not
depend on `sunrise-storage`, the client vault: the blob chunk store it shares
with the client is `sunrise-private-file`'s, and the wait for SQLCipher to
initialise is `sunrise-sqlcipher`'s. Its only view into an op is `sunrise_cbor::decode_envelope_header`, a type
with no payload field.

Why Rust: shares the wire-format crate with the client core (one source of truth for the protocol) and is operationally cheap.

## Stateless scale-out

Built as [ADR-0062](../11-adr/0062-relay-scale-out-storage-seam.md)
decides, for metadata and for blobs on an object store
([`self-hosting.md`](./self-hosting.md) §Blobs on an object store). The server scales
horizontally over one Postgres database. Each instance:

- Holds the open event streams.
- Reads/writes Postgres for metadata, sync sessions, rate limits and the
  durable relay log, op envelopes included.
- Learns of ops another instance accepted from Postgres `LISTEN/NOTIFY`, and
  reads them out of the shared log to fan out to its own streams.
- Reads/writes blobs in one bucket of an S3-compatible object store
  (`[blobs] backend = "s3"`), or on a filesystem every instance mounts.

Single-instance self-host has none of this.

## Self-host single binary

For T2 deployments, a "single binary" mode bundles SQLite and disk-backed blob storage. It is the default: `sunrise-server` has no external dependencies and runs as `./sunrise-server -c sunrise.toml` on a small VM.

## Operational requirements

- TLS termination handled by a reverse proxy; the binary terminates none.
- Backup: as built, `sunrise-server admin backup <dest_dir>` while the relay
  runs — it copies the SQLite database (op log included) and then the blob
  tree; see [`self-hosting.md`](./self-hosting.md#backup). Several nodes over
  Postgres back up with Postgres's own tools and the shared blob mount's.
- Monitoring: `/metrics` Prometheus endpoint with content-free metrics. The
  metrics and any admin surface MUST be reachable on loopback only, or behind
  operator authentication; a public bind MUST NOT serve them. `build_service`
  (`crates/sunrise-server/src/lib.rs`) enforces this through
  `api::operator_surface` (`crates/sunrise-server/src/api/mod.rs`), which
  **mounts `/metrics` only when the listener is loopback** and logs
  `srv.start.metrics_withheld` when it is not. On a non-loopback bind it merges
  an empty router, so the operation is absent from the OpenAPI description as
  well as from the routing table. An operator who
  wants the endpoint remotely puts a reverse proxy in front of the loopback
  bind. It was previously merged into the public router with no auth layer and
  no bind check, which published the counter set on any public deployment.
- No DB migrations require downtime — additive SQL only.

## Versioning

The server and every client speak wire protocol 1, and **the version is negotiated**: `Hello::negotiate` (`crates/sunrise-wire-protocol/src/negotiation.rs`) picks the highest version both sides support, and with one version on each side the intersection is `{1}` ([`../05-sync/wire-protocol.md`](../05-sync/wire-protocol.md) §Versioning). A second wire protocol version is added through that same negotiation, with the server accepting both for an overlap window rather than switching everyone at once. A client whose supported set does not intersect the server's gets `SYNC_PROTOCOL_VERSION_MISMATCH` and a clear "please update Sunrise" message.

Persisted server-side structures (recovery blobs at rest; snapshot blobs the server relays opaquely) follow the uniform 5-byte magic prefix from [`../10-cross-cutting/protocol-versioning.md`](../10-cross-cutting/protocol-versioning.md) §3. The server does not introspect these payloads; it stores opaque bytes.

## Not built

None of these is ranked on the roadmap ([`../roadmap.md`](../roadmap.md)).

- **Managed cloud, plan tiers and billing** ([ADR-0027](../11-adr/0027-v1-self-host-first.md)). There is one server shape and no tiers.
- Cross-server federation.
- Foreground-service "always-on" sync on Android — moot today, as there is no Android client at all ([ADR-0027](../11-adr/0027-v1-self-host-first.md) clause 4).
