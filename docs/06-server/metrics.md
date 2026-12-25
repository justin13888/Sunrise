---
status: accepted
---

# Metrics catalogue

This is the complete set of Prometheus metrics the relay exposes or is to expose, and the contract
each one answers to. Every row is marked **current** (the tree emits it) or **target** (specified,
not built, and the issue that builds it is named). [`observability.md`](./observability.md)
§Metrics carries the gate-checked list of names the tree emits, extracted from the source; a name
marked current here is in that block, and a name marked target is not.

Everything below is normative. A new metric is added here first, in the same pull request that
emits it.

## Rules

1. **Naming.** `sunrise_<area>_<measure>_<unit>`. Counters end in `_total`, durations in
   `_seconds`, sizes in `_bytes`. Units are always base units (seconds, bytes), never ms or KiB.
2. **Types.** Counters only go up. A counter is incremented where its event happens, or, where the
   authoritative count lives outside the registry (the kernel's CPU time, a count kept beside a
   call site that holds no registry), copied from that count at scrape time
   (`Metrics::set_counter`); one name has one source. Gauges are sampled at scrape time from
   authoritative state (a row count, a map length, a file size), or are process constants set once
   at startup. They are never maintained by paired inc/dec calls that can drift, and the registry
   offers no such call. The one counted shape allowed is an occupancy
   (`crates/sunrise-server/src/metrics.rs#Occupancy`): each holder takes a guard whose `Drop`
   releases it, so every exit — completion, an early return, a panic, a dropped future — releases
   it and nothing can forget to. Histograms use the fixed bucket sets named below, so dashboards and
   alerts can compare across releases.
3. **Labels are bounded and never identify anyone.** Only the names in §Label allowlist may appear.
   An account, device, stream, op, entity, blob or upload id, an email, an IP address, a raw path or
   a token MUST NOT appear as a label value, in any form (hashed included). The registry refuses a
   label name off the allowlist at the call, and
   `crates/sunrise-server/tests/metric-label-safety.rs` holds the rest (see §Enforcement).
4. **Exposure.** `/metrics` on the main listener stays loopback-only
   (`srv.start.metrics_withheld` otherwise). An operator who wants remote scraping puts an
   authenticated scraper on the host, or sets `[server] operator_listen`: a second listener
   that serves `GET /metrics` and readiness and nothing else, from the same registry, for a deployment whose main
   bind cannot be loopback (a Kubernetes pod scraped on its pod IP). It is unauthenticated like the
   loopback route, so only the scraper may reach it: a named container port no Service route or
   Gateway reaches, behind a network policy. Scrapes on it pass through none of the main listener's
   interceptors, so they are not counted in the `sunrise_http_*` series they read. It may not be
   the main `listen` address; [`self-hosting.md`](./self-hosting.md) §Config documents
   the key and its refusals. The reverse-proxy
   configurations shipped in [`deploy/`](../../deploy/) MUST NOT route `/metrics`: each answers it
   with its own `404`, and the `Deploy test` CI job asserts that from outside.
5. **Cost.** Recording a metric on a hot path MUST NOT take a lock. The registry
   (`crates/sunrise-server/src/metrics.rs#Metrics`) is a fixed table of `OnceLock` slots probed from
   a hash of the name and labels: a series is written once, on first touch, and every later
   observation is a probe and an atomic add. The only wait is two threads racing to create the same
   slot's series, once per series for the life of the process.
6. **Bounded series.** The table holds a fixed number of series (`metrics::CAPACITY`, 4096) and
   never grows. An observation that would need a new series in a full table, that carries a label
   off the allowlist, or that reuses a name under a second type is dropped and counted in
   `sunrise_metrics_series_dropped_total`. That counter is always present, so a zero is a reading.
   A debug build panics on the off-allowlist label instead, so a test that adds one fails at the
   call.

## Label allowlist

Each label's value set is closed, and the right-hand column bounds it. This table and
`crates/sunrise-server/src/metrics.rs#LABEL_ALLOWLIST` are the same list; the gate test fails if
they diverge.

| Label | Values | Bound |
|---|---|---|
| `endpoint` | The matched operation's OpenAPI path template in its `{param}` spelling, e.g. `/api/v1/devices/{device_id}`; `unmatched` for a request no operation matched | the route table (40 operations at the time of writing), plus one |
| `method` | The matched operation's HTTP verb; `-` for `unmatched` | 6 |
| `status` | HTTP status code actually returned, as three digits | ~15 |
| `kind` | the sort of call made on the attachment store: `write`, `read`, `delete`, `list`, `probe`, `backup` | 6 |
| `provider` | `apns`, `fcm`, `web` | 3 |
| `result` | `ok`, `failed`, `rejected`, `rate_limited`, `timeout`, `dropped`; and on `sunrise_pairing_total`, `opened`, `relayed`, `gone`, `aborted`, `expired` | 11 |
| `reason` | The typed error code (`crates/sunrise-error/codes.toml`), or the closed enum the metric's own row names where every failure shares one code | the code registry, or the row's enum |
| `scope` | `ip`, `account`, `device`, `relay` | 4 |
| `direction` | `upload`, `download` | 2 |
| `state` | `active`, `revoked` | 2 |
| `version`, `commit` | build metadata, on `sunrise_build_info` only | 1 series per process |
| `wire_proto`, `crypto_suite` | negotiated protocol constants | small integers |

`le` appears on a histogram's `_bucket` lines. It is the exposition format's own bucket bound,
written by the renderer from the fixed bucket set, and no call site supplies it.

### Enforcement

`crates/sunrise-server/tests/metric-label-safety.rs` builds the server through
`sunrise_server::build_service`, drives every operation in the published OpenAPI description with
an id-shaped sentinel in every path parameter and the query string, plus one path nothing matches,
and scrapes `/metrics`. It asserts that only allowlisted label names appear, that every family has a
`# TYPE` line, that every label value is drawn from the set above and is not id-shaped, and that a
second pass with a different id adds no series. The one exemption from the id-shape check is
`commit`, a build constant whose full git SHA is id-shaped by design: it is held instead to
`unknown` or 7 to 64 lowercase hex digits, and to a single value per process. A route added later is
in the description, so it is driven without anyone adding it to the test.

## Catalogue

### Process and build

| Metric | Type | Labels | Status | Meaning |
|---|---|---|---|---|
| `sunrise_build_info` | gauge (=1) | `version`, `commit` | current | Build identity, so every other series can be joined to a release. `version` is the crate version; `commit` is `SUNRISE_BUILD_COMMIT` at compile time, or `unknown` when the build did not set it. |
| `sunrise_start_time_seconds` | gauge | — | current | Unix time the process started, from the server's clock; restarts show as steps. |
| `process_*` | standard | — | current | The Prometheus process collector, sampled from `/proc/self` at scrape time (`metrics::process`): `process_cpu_seconds_total` (counter), `process_resident_memory_bytes`, `process_virtual_memory_bytes`, `process_threads`, `process_open_fds`, `process_max_fds` and `process_start_time_seconds`. Linux only, which is what the relay ships as; another platform has no series rather than zeros. `process_max_fds` is absent when the limit is unlimited, `process_start_time_seconds` when the boot time cannot be read. These names are outside the `sunrise_` pattern, so the extracted block in `observability.md` does not list them. |
| `sunrise_metrics_series_dropped_total` | counter | — | current | Observations the registry refused (Rule 6). Any increase is a defect at a call site. |

### HTTP

| Metric | Type | Labels | Status | Meaning |
|---|---|---|---|---|
| `sunrise_http_requests_total` | counter | `endpoint`, `method`, `status` | current | Every request that produced a response head, recorded by `api::observe::HttpMetrics`. |
| `sunrise_http_request_duration_seconds` | histogram (latency buckets) | `endpoint`, `method` | current | Time to the response head. For a buffered response that is the whole request; for the SSE `events` endpoint it is time to the first byte, because the stream is long-lived by design. |
| `sunrise_http_in_flight_requests` | gauge | — | current | Matched requests inside the handler stack right now, the scrape that reads it included when it came in on the main listener (one on `[server] operator_listen` is not). An occupancy (Rule 2) held by `api::observe::RequestMeter` for the request's whole future, so a client that leaves mid-handler releases it when the future is dropped, which no observer hook reports. It ends with the response head, as the duration does: an open event stream is `sunrise_sync_streams_active`. A request no route matched is answered without entering the stack and is not counted. |
| `sunrise_ratelimit_rejected_total` | counter | `endpoint`, `scope`, `reason` | current | Requests refused with `429 RATE_LIMITED` under [`api.md`](./api.md) §Rate limits, by the matched route's template, by what the refusal counted against, and by which budget it was. `scope` is `ip` for a client address, `device` or `account` for a budget charged after authentication (`account` also where a caller signed with no device), and `relay` for a table that is full whoever asks. `reason` is the route group (`probe`, `meta`, `bootstrap`, `account`, `blob`, `sync`, `pairing`), `failed_auth`, or the budget: `sync_requests`, `ops`, `blob_up`, `blob_down`, `sessions`, `streams`, `open_uploads`, `pair_attempts`, `pair_lookups`, `pair_sessions`. Recorded by `api::ratelimit`. |
| `sunrise_ratelimit_unenforced_total` | counter | `reason` | current | Rate decisions that admitted a request because the limiter could not decide: `store_failed`, the shared Postgres store did not answer; `table_full`, the in-process table held 65,536 keys still in use. One request makes up to four decisions. |

### Authentication

| Metric | Type | Labels | Status | Meaning |
|---|---|---|---|---|
| `sunrise_auth_verify_total` | counter | `result`, `reason` | current | Bearer verification outcomes, counted by `auth::Metered`, which every verifier the server installs sits behind. `ok`, with no `reason`; `rejected` with `reason` `missing` (no or malformed token), `invalid` (signature or claims), or `expired`; `failed` with `reason` `unreachable`, the issuer's key set could not be read, which is the relay's failure rather than the caller's. A closed enum rather than the error code, because `missing` and `invalid` both answer `AUTH_TOKEN_INVALID`. |
| `sunrise_oidc_jwks_fetch_total` | counter | `result` | current | Key-set fetches by the OIDC verifier, `ok` or `failed`, including the throttled `kid`-miss refetch. A key served from the cache is not a fetch. |
| `sunrise_device_sig_rejected_total` | counter | `reason` | current | A device signature that failed verification, after the device resolved to an active row. Every one answers `AUTH_DEVICE_SIG_INVALID`, so `reason` is this closed enum instead: `skew` (the `Date` is outside the window), `bad_signature`, `malformed` (a header or body the scheme cannot read), `bad_device_key` (the registered key is unusable). An unknown or revoked device is refused before verification and is not counted here. |
| `sunrise_recovery_step_up_refused_total` | counter | — | current | |
| `sunrise_recovery_blob_fetch_total` | counter | — | current | |
| `sunrise_recovery_blob_replace_total` | counter | — | current | Recovery blobs replaced through `PUT /api/v1/accounts/me/recovery_blob`. |
| `sunrise_identity_chain_pin_total` | counter | — | current | Identity chains pinned through `PUT /api/v1/accounts/me/identity_chain`. |
| `sunrise_key_bundle_pin_total` | counter | — | current | Key bundles pinned through `PUT /api/v1/accounts/me/key_bundle` ([ADR-0069](../11-adr/0069-the-accounts-keys-travel-as-an-identity-sealed-bundle.md)). |

### Accounts and devices

| Metric | Type | Labels | Status | Meaning |
|---|---|---|---|---|
| `sunrise_accounts` | gauge | — | current | Account rows, counted at scrape time (`Store::stats`), those pending deletion included. |
| `sunrise_devices` | gauge | `state` | current | Device rows by state, `active` or `revoked`, counted at scrape time in the same read. |
| `sunrise_account_create_total` | counter | — | current | |
| `sunrise_account_delete_total` | counter | — | current | Accounts erased, by the maintenance pass once their grace period has run or by `admin account delete --immediately`. A confirmed request that has not been erased yet is not counted; `admin stats` reports those as `accounts_pending_deletion`. |
| `sunrise_devices_register_total` | counter | — | current | |
| `sunrise_devices_revoke_total` | counter | — | current | |
| `sunrise_devices_reinstate_total` | counter | — | current | Reinstatements that made a revoked row active again, on the signed word of the device recorded as its revoker (ADR-0056 §5). A retry that finds the row already active is not counted. |
| `sunrise_devices_rename_total` | counter | — | current | Renames a device made of its own relay label through `PUT /api/v1/devices/me/nickname`, once per accepted request. |

### Sync and relay

| Metric | Type | Labels | Status | Meaning |
|---|---|---|---|---|
| `sunrise_sync_sessions_active` | gauge | — | current | Live sync sessions, sampled at scrape time after reaping expired and idle ones (`sync_session.rs`). |
| `sunrise_sync_streams_active` | gauge | — | current | Open SSE event streams, replaying or live: the guards `drain::Drain::track_stream` holds for each stream's task, which ends when the client goes away. |
| `sunrise_sync_session_total` | counter | — | current | |
| `sunrise_sync_refresh_total` | counter | — | current | |
| `sunrise_sync_stream_total` | counter | — | current | |
| `sunrise_sync_negotiate_refused_total` | counter | `reason` | current | A refused `POST /sync/session`. `reason` is the refusal's typed error code, `NegotiationError::as_error_code`. |
| `sunrise_sync_resume_conflict_total` | counter | — | current | |
| `sunrise_sync_ops_received_total` | counter | — | current | Ops in batches `POST /sync/ops` stored as fresh. A duplicate batch is re-acked and not counted here; `sunrise_relay_batch_duplicate_total` counts it. |
| `sunrise_sync_ops_delivered_total` | counter | — | current | Ops handed to subscriber streams, by the durable replay a stream opens with and by the live fan-out after it, counted once the event is queued for the response body. A stream's own batch, which it skips, is not counted. The count rides with the frame (`RelayFrame::n_ops`, `relay_frames.n_ops`), so no delivery decodes one. |
| `sunrise_sync_batch_ops` | histogram (count buckets) | — | current | Ops per fresh batch, observed beside `sunrise_sync_ops_received_total`. |
| `sunrise_sync_fanout_latency_seconds` | histogram (latency buckets) | — | current | From accepting a batch to handing it to the last live subscriber's event stream. The clock starts in `POST /sync/ops` once the signed body has been read and verified, so the rate charge and the durable append are inside it; it stops when the last stream that `relay::RelayHub::publish` reached has queued the event for its response body (`relay::FanoutClock`). The socket write after that belongs to the HTTP stack and is not seen. One observation per fresh batch that was delivered to at least one live stream: a batch with no stream open is not a fan-out and is not observed, nor is one that only its author's own stream received (that stream skips its own batch, and a skip closes its copy without counting as a delivery), and neither is one whose receiving stream ended or lagged past the broadcast buffer before delivering it. This is the server's share of the end-to-end sync budget in [`performance-budgets.md`](../10-cross-cutting/performance-budgets.md). |
| `sunrise_sync_bus_fanout_latency_seconds` | histogram (latency buckets) | — | current | The same fan-out on a relay that runs over Postgres, measured on each node that delivers: from this node's connection receiving the bus's notice to handing the frame to its last live subscriber here, the read of the frame included. It leaves out the accepting node's append and the notice's travel, because timing those would compare two machines' clocks. Such a relay reports nothing under `sunrise_sync_fanout_latency_seconds`. A frame read after the bus reconnected has no notice to time from and is not observed. |
| `sunrise_sync_stream_lagged_total` | counter | — | current | Event streams ended because they fell a whole live buffer (256 batches) behind and the relay dropped batches they had not read. The stream closes with a retryable `SYNC_NETWORK_UNAVAILABLE`, and the client resumes from the last batch it was sent. A slow client, or a relay short of CPU. |
| `sunrise_relay_append_failed_total` | counter | — | current | |
| `sunrise_relay_batch_duplicate_total` | counter | — | current | See [`observability.md`](./observability.md). |
| `sunrise_relay_batch_overlap_total` | counter | — | current | |
| `sunrise_relay_cursor_gap_total` | counter | — | current | |
| `sunrise_relay_log_bytes` | gauge | — | current | Ciphertext bytes held in the durable relay log, summed at scrape time. |
| `sunrise_relay_log_evicted_total` | counter | — | current | Frames evicted by the age bound or the per-channel byte cap, counted by the append whose transaction deleted them. Frames removed with an erased account are not evictions and are not counted. |

### Blobs

| Metric | Type | Labels | Status | Meaning |
|---|---|---|---|---|
| `sunrise_snapshot_pin_total` | counter | — | current | Stream snapshot records pinned through `PUT /api/v1/snapshots/{stream_id}` ([ADR-0068](../11-adr/0068-a-streams-snapshot-travels-as-a-pinned-blob.md)). |
| `sunrise_blob_init_total`, `sunrise_blob_chunk_total`, `sunrise_blob_finalize_total`, `sunrise_blob_fetch_total` | counter | — | current | |
| `sunrise_blob_hash_mismatch_total` | counter | — | current | |
| `sunrise_blob_bytes_total` | counter | `direction` | current | Ciphertext bytes moved: `upload` as each chunk is stored, `download` as each chunk is read for a fetch, so an abandoned fetch counts what was read for it. |
| `sunrise_blob_storage_bytes` | gauge | — | current | Ciphertext bytes at rest: the sum of the committed-blob ledger (`committed_blobs`, one row per readable blob, `crates/sunrise-server/src/store/blob_ledger.rs`), read at scrape time. `finalize` writes the row once the manifest exists, the maintenance pass's collection removes it, and an account's erasure cascades it. A tombstoned blob counts until it is collected. A blob the ledger does not hold (committed before migration 0005, or a finalize interrupted between its manifest and its row) is backfilled from its manifest by the next maintenance pass. |
| `sunrise_blob_store_duration_seconds` | histogram (latency buckets) | `kind`, `result` | current | One call to the store that holds attachments, the filesystem or S3, by what kind of call it was: `write` and `read` move chunks and manifests, `delete` and `list` are mostly the maintenance pass, `probe` is the readiness check, `backup` is `admin backup`'s copy and appears only in that process. `failed` is the store's own failure, an unreachable bucket or a full disk; a chunk sent for an upload that is not open is an answer and counts as `ok`. Timed by `blob::MeteredBlobs`, which wraps every backend. |
| `sunrise_blob_upload_duration_seconds` | histogram (transfer buckets) | — | current | From `init` to a successful `finalize`, on the relay's clock. The open time is kept in the upload's pending area (`opened`), so it does not depend on `[limits]`. An upload whose open time cannot be read is not sampled. |
| `sunrise_blob_gc_deleted_total` | counter | — | current | Tombstoned blobs reclaimed by the maintenance pass, once `[storage] gc_grace_days` had passed and every active device had acknowledged the tombstone. Blobs removed with an erased account are not counted here. |

### Push

| Metric | Type | Labels | Status | Meaning |
|---|---|---|---|---|
| `sunrise_push_register_total` | counter | — | current | |
| `sunrise_push_dispatch_total` | counter | `provider`, `result` | current | One per wake-up push, by how it ended: `ok` delivered; `rejected` refused by the provider, including a dead token, which is deleted; `rate_limited` throttled by the provider past every retry, or not sent because the device was at its ten-a-minute cap; `failed` a server or transport error past every retry; `timeout` no answer past every retry; `dropped` the dispatch queue was full, so the wake was discarded before any device was looked up. Coalesced ops are not counted. No series exists until `[push]` configures a provider. |
| `sunrise_push_dispatch_duration_seconds` | histogram (latency buckets) | `provider` | current | Time for one provider round trip, observed per attempt, retries included. |

### Pairing

| Metric | Type | Labels | Status | Meaning |
|---|---|---|---|---|
| `sunrise_pairing_total` | counter | `result` | current | The pairing rendezvous (`api/pairing.rs`), one per outcome: `opened` a new device's first message opened a session, which is one pair attempt; `relayed` any later message was buffered; `gone` a send or receive named no live session of the caller's account, including a fourth message from one role, which drops the session; `rate_limited` opening a session was over a pair-attempt limit or the session table was full; `aborted` an abort dropped a live session; `expired` a session reached its 300 s lifetime and was swept. |

### Storage

| Metric | Type | Labels | Status | Meaning |
|---|---|---|---|---|
| `sunrise_db_query_duration_seconds` | histogram (latency buckets) | `endpoint` | current | Time one request spent in the store, summed over every store operation it took (`Store::tx`), the wait for the connection included, by the matched route's template; one observation per request that took the store at all, recorded by `api::observe::RequestMeter`. An event stream's replay reads run in its own task after the response head and are not part of its request. Per-statement labels are forbidden: an unbounded set in disguise. |
| `sunrise_db_busy_total` | counter | — | current | Store statements that failed with `SQLITE_BUSY` once the [#358](https://github.com/justin13888/Sunrise/issues/358) `busy_timeout` had run out: another connection (an `admin` command, a backup) held the database longer than the operator allowed. SQLite's own retries inside the timeout are not visible and not counted. Process-wide, counted where a SQLite error becomes a `StoreError` and copied in at scrape time. |
| `sunrise_db_pool_wait_seconds` | histogram (latency buckets) | `result` | current | How long a caller waited for a connection from the Postgres pool: `ok`, `timeout` (every connection stayed in use for the pool's whole wait) or `failed` (the database refused a new one). No series on SQLite, which has no pool. |
| `sunrise_db_size_bytes` | gauge | — | current | The main database file plus its WAL, sampled at scrape time. An in-memory store has no series. |

### Upkeep

| Metric | Type | Labels | Status | Meaning |
|---|---|---|---|---|
| `sunrise_backup_last_success_timestamp_seconds` | gauge | — | current | Unix time the last `sunrise-server admin backup` finished. The command writes it into the live database, and the relay reads it at scrape time, so it survives a restart of either. No series before the first backup, nor on Postgres, whose backups are Postgres's own tools'. |
| `sunrise_backup_last_duration_seconds` | gauge | — | current | How long that backup took. |
| `sunrise_maintenance_last_success_timestamp_seconds` | gauge | — | current | Unix time this process last finished a maintenance pass with nothing left behind. A pass that failed, or that skipped an item it could not erase, does not move it. No series until the first clean pass after a start. On Postgres one node leads each pass, so take the `max` over the nodes. |
| `sunrise_maintenance_last_duration_seconds` | gauge | — | current | How long that pass took. |

## What became of the counter-only names

[#356](https://github.com/justin13888/Sunrise/issues/356) replaced a registry of 25 unlabelled
counters. Each is kept, gained a label, folded, or deleted:

| Before | After |
|---|---|
| `sunrise_device_sig_rejected_total` | Kept, gains `reason`. |
| `sunrise_sync_negotiate_refused_total` | Kept, gains `reason`. |
| `sunrise_devices_list_total` | Folded into `sunrise_http_requests_total{endpoint="/api/v1/devices",method="GET"}`, which counts the same requests and their outcome. |
| `sunrise_push_apns_total`, `sunrise_push_fcm_total`, `sunrise_push_web_total` | Deleted. They were reachable only through `LoggingProvider`, which nothing constructed and which [#362](https://github.com/justin13888/Sunrise/issues/362) removed; `sunrise_push_dispatch_total{provider,result}` supersedes them. |
| Every other name | Kept unchanged, as an unlabelled counter. |

## Reading a relay of several nodes

On Postgres each replica reports the row-count gauges (`sunrise_accounts`, `sunrise_devices`,
`sunrise_relay_log_bytes`, `sunrise_blob_storage_bytes`) for the shared store. Aggregate them with
`max`, not `sum`.

## Bucket sets

| Name | Upper bounds (seconds, or a count) |
|---|---|
| latency | 0.001, 0.0025, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1, 2.5, 5, 10 |
| transfer | 0.1, 0.5, 1, 2.5, 5, 10, 30, 60, 120, 300 |
| count | 1, 2, 4, 8, 16, 32, 64, 128, 256, 512 |

These are `metrics::LATENCY_BUCKETS`, `TRANSFER_BUCKETS` and `COUNT_BUCKETS`. The latency set
places a bound at the 0.5 s p99 sync target, so that SLO can be read straight from
`_bucket{le="0.5"}`.

## Alerts

[`alerts.yaml`](../../deploy/helm/sunrise-server/files/alerts.yaml) holds one Prometheus rule for
each of these, and [`dashboard.json`](../../deploy/helm/sunrise-server/files/dashboard.json) is a
Grafana dashboard over the same metrics. The chart installs both, and
[`self-hosting.md`](./self-hosting.md) §Alerts and dashboard says how to load them without it.

| Alert | Fires when | What it means |
|---|---|---|
| `SunriseFanoutSlow`, `SunriseBusFanoutSlow` | p99 of `sunrise_sync_fanout_latency_seconds`, or of `sunrise_sync_bus_fanout_latency_seconds` on a relay of several nodes, is over 0.1 s for 10 min | That is the relay's leg of the 500 ms end-to-end budget, so a breach spends headroom before users feel it. |
| `SunriseServerErrors` | over 1 % of `sunrise_http_requests_total` is 5xx for 5 min | |
| `SunriseClientLooping` | `sunrise_ratelimit_rejected_total` keeps rising for 15 min with `scope` `device` or `account` | One signed-in client is looping. A device's own signature is what it is refused under, so `account` alone would miss every signed client. An attack from outside shows as `ip`, and is not this alert. |
| `SunriseCursorGap` | `sunrise_relay_cursor_gap_total` rises at all | A device will never receive that data from the relay. |
| `SunriseBlobHashMismatch` | `sunrise_blob_hash_mismatch_total` rises at all | An upload's bytes were not what its client named. |
| `SunriseDatabaseBusy` | `sunrise_db_busy_total` rises at all | Each one is a request the store refused. |
| `SunriseMetricsDropped` | `sunrise_metrics_series_dropped_total` rises at all | A defect in the relay, and the other alerts may be blind. |
| `SunriseBackupStale` | no `admin backup` has succeeded for two days | Fires only once a first backup exists: the relay cannot tell a backup that never ran from one taken by other means, as every Postgres install's is. |
| `SunriseMaintenanceStale` | no maintenance pass has succeeded for a day | Accounts past their grace period are not being erased. |
| `SunriseBlobStoreFailing` | calls to the attachment store fail for 5 min | |
| `SunriseDatabasePoolExhausted` | callers fail to get a Postgres connection for 5 min | |
| `SunriseRateLimitsUnenforced` | the limiter admits what it cannot decide for 5 min | The relay stays up, without its rate limits. |
