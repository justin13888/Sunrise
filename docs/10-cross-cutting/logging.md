---
status: accepted
---

# Logging

This spec defines the logging contract for every package and binary in the Sunrise workspace. It is one of two operational substrates that every other spec depends on; the other is [protocol-versioning](./protocol-versioning.md).

> **Revised 2026-08.** This document originally specified a bespoke logger — its own levels, dispatch, sinks, span propagation, throttle, and record schema — implemented in `crates/sunrise-log`. That crate was never wired into anything. [ADR-0010](../11-adr/0010-logging-strategy.md#amendment-2026-08-tracing-carries-the-transport) records the decision to hand the transport to **`tracing` + `tracing-subscriber`** and keep only the redaction discipline in-house, and names exactly what was given up. The sections below describe what runs.

Logs are structured, machine-parsable, and redaction-safe by construction. The Rust logging API is `tracing`; ad-hoc `println!`, `eprintln!`, `console.log`, `print()`, `os_log`, `Log.i()`, etc. are forbidden in shipped code (the workspace clippy config denies `print_stdout` and `print_stderr`).

---

## 1. Goals and non-goals

| Goal | Why |
|---|---|
| Same log shape from every crate and binary so a single ingest pipeline parses all of it. (The original "six platforms" framing assumed a Bun server and native mobile clients; neither exists — see [ADR-0012](../11-adr/0012-web-wasm-deferred.md) and [ADR-0007](../11-adr/0007-mobile-strategy.md).) | One grep, one schema, one alert rule. |
| Plaintext user data MUST never reach a log sink. | E2EE app; logs are not encrypted. |
| Every log line carries enough context to reconstruct a causal chain across packages and devices without including identifiers that could deanonymize a user. | Debuggability without surveillance. |
| Logging is cheap when disabled and bounded when enabled. | Mobile battery, terminal scrollback, server cost. |
| **Non-goal**: logs are not a replacement for [telemetry](./telemetry-and-privacy.md) or [observability metrics](../06-server/observability.md). Logs answer "what happened on this device in this minute"; telemetry answers "how does the fleet behave"; metrics answer "is the server healthy". |

---

## 2. Levels

Five levels, RFC-5424-aligned semantics. In Rust these **are** `tracing::Level`; there is no parallel enum.

| Level | When to use | Default enabled in |
|---|---|---|
| `trace` | Per-byte parse decisions, inner-loop counters, frame-by-frame UI events. Off by default everywhere. | Dev builds with `SUNRISE_LOG=trace`. |
| `debug` | One-per-operation diagnostic detail: "applied op_id=…", "fetched chunk #3/12", "FTS query took 4 ms". | Dev/CI. Production releases ship with `debug` filtered out except for opt-in diagnostic mode. |
| `info` | One-per-significant-event: app launch, sync session opened, vault unlocked, key rotated, integration sync started/finished, billing tier changed. | All builds. |
| `warn` | Recoverable degradation: backoff after retry, push provider rate limit hit, non-canonical CBOR rejected, sync stall > 30 s. | All builds. |
| `error` | Operation failed and user-visible behavior is affected: vault decrypt failure, sync auth rejection, attachment upload aborted, crash about to be reported. | All builds. |

`fatal` does not exist as a separate level. A condition that would be `fatal` is logged at `error` immediately followed by a controlled abort path. Crash reporting is described in [telemetry-and-privacy.md](./telemetry-and-privacy.md).

**Production default**: `info` and above to disk + remote sink (where applicable); `warn` and above shown in user-facing diagnostic panel.

**Diagnostic mode** (not implemented): a per-device toggle raising verbosity to `trace` for 30 minutes and offering an "export diagnostic bundle" action. It has no code behind it and no sink to feed. Raising verbosity today means setting `SUNRISE_LOG` and restarting.

---

## 3. Structured field schema

Every log line is a JSON object produced by `tracing-subscriber`'s JSON
formatter with `flatten_event(true)`, so context fields sit at the top level
next to the envelope:

```json
{
  "timestamp": "2026-05-08T12:34:56.789Z",
  "level":     "INFO",
  "message":   "relay session opened",
  "ev":        "srv.sync.session_open",
  "target":    "sunrise_server::api::sync",
  "account_h": "a3f9c1d2",
  "wire_v":    1,
  "span":      { "name": "http.request", "method": "GET", "endpoint": "/api/v1/health" }
}
```

| Field | Required | Type | Notes |
|---|---|---|---|
| `timestamp` | yes | RFC 3339, millisecond precision, UTC, `Z` suffix | `sunrise_log::Rfc3339Millis`. Ordering within a process. |
| `level` | yes | `TRACE`\|`DEBUG`\|`INFO`\|`WARN`\|`ERROR` | `tracing::Level`, uppercase — the formatter's spelling, not ours. |
| `message` | yes | string | Human-readable summary, ≤ 200 bytes. NEVER interpolate plaintext user data. |
| `target` | yes | string | The emitting module path. Replaces the old `pkg` + `mod` pair, which were the same information split in two. |
| `ev` | yes | `^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*$` | Hierarchical event name; first segment is the package short id (`sync`, `db`, `ui`, `srv`, …). New values require an entry in [`log-events.md`](./log-events.md), enforced by `crates/sunrise-log/tests/event_catalog/`. |
| `span` | no | object | The innermost active span: its `name` plus its fields. Absent outside a span. The ancestor list is not emitted. |
| *context* | — | scalar | Any other top-level key. MUST come from the §6 allowlist; `sunrise_log::RedactionLayer` refuses the event otherwise. |
| `err_code`, `err_kind`, `retryable`, `cause` | no | see §5 | The error envelope, flattened rather than nested. |

Encoding: NDJSON (one JSON object per `\n`), UTF-8. `schemas/log-record.v1.json`
describes this shape and is validated against live subscriber output by
`crates/sunrise-log/tests/record_schema.rs`.

**Dropped from the original schema.** `pkg` and `mod` collapsed into `target`.
`dev` and `app` are not on every record — there is no `device_log_salt`
infrastructure, so a `dev` field would have been an unsalted device id or a
constant. `proto` moved from every record to the binary's startup event
(`srv.start` / `ui.start`), which costs a join and saves ~50 bytes a line to
restate three numbers that cannot change while the process lives. See
[ADR-0010](../11-adr/0010-logging-strategy.md).

---

## 4. Trace and span propagation

Spans are `tracing` spans. `#[instrument]`, `Span::in_scope`, and the automatic
`Instrument` future adapter give the causal chain, and the current span's
fields ride every record emitted inside it (the `span` object in §3).

Entry points that begin user-visible work open a span: the server opens
`http.request` per request (`sunrise_server::api::observe`) and the
sync driver's session is one scope. Within it, nested spans are created only
where `target` + `ev` do not already say which operation is running.

**OpenTelemetry correlation.** With `[observability]` configured, the relay
exports traces ([`../06-server/observability.md`](../06-server/observability.md)
§Tracing), and while a *sampled* request runs its handler sits inside an
`http.request` span that also carries `trace_id` and `span_id` — the ids of the
request's root span — so every record written during the request names the
trace it belongs to under `span`. A request that is not sampled, or a relay
without the table, writes the records it always did. The relay joins a
client's W3C `traceparent` when one is sent, but no Sunrise client sends one
yet, so the paragraph below still describes cross-device propagation.

**Not implemented: cross-device propagation.** The original spec carried a ULID
`trace` id across the wire in `x-sunrise-trace` / a `trace` frame field, so a
client operation and the relay's handling of it shared an id. `tracing` has no
opinion about wire formats and nothing in `sunrise-wire-protocol` populates
that field, so a server-side span today is rooted at the server. The `Hello`
frame already carries an (unused) `trace` string; wiring it is a follow-up, not
something this revision delivered.

---

## 5. Errors

The error envelope is four flat fields, set on `warn` and `error` records:

```json
"err_code":  "SYNC_AUTH_REJECTED",
"err_kind":  "transient" | "permanent" | "user" | "internal",
"retryable": true,
"cause":     "string, ≤ 500 bytes, MUST NOT contain plaintext user data"
```

Flat rather than a nested `err` object because `tracing` records scalars: a
nested object would mean serialising a struct into one field and losing the
ability to filter on `err_code` in an ingest query.

`err_code` MUST be a value from the `ErrorCode` enum in
[error-handling.md](./error-handling.md). `cause` is the bottom-most `source()`
chain message after redaction; if redaction is uncertain, `cause` is omitted.

---

## 6. Redaction — what may NEVER appear in any log field

The following classes of data MUST NOT appear in `message`, any context field, `cause`, span names, span fields, or any other log surface, at any level, ever:

- **Plaintext content** of any user-authored entity: task title/body, note body, attachment file name, integration external title, person name, email address (except as described in §6.1), Stream name, Context name, tag value, recurrence rule description, search query, dictation transcript.
- **Cryptographic key material**: identity private keys, device private keys, wrap keys, stream keys, recovery passphrases, OAuth refresh tokens, push tokens, session secrets, signature private halves.
- **Authentication tokens in plaintext**: bearer tokens, OAuth access tokens, password fragments, OTP codes.
- **Stable identifiers** that map to a person across logs: full `device_id`, full `account_id`, full `idn_…` identity id, full `tsk_…`/`stm_…`/etc. entity ids, IP address (server logs may store `/24` IPv4 or `/48` IPv6 prefixes only, see §6.2).

### The allowlist

The authoritative list is `ALLOWED` in `crates/sunrise-log/src/field.rs` — data,
not prose, so the enforcement below reads the same thing this section
describes. Adding a key there is an assertion that values under that name can
never be user-authored content. Broad shapes:

| Key shape | Form | Origin |
|---|---|---|
| `stream_h`, `task_h`, `block_h`, `routine_h`, `note_h`, `attachment_h`, `person_h`, `account_h`, `device_h`, `entity_h` | first 4 bytes of `BLAKE3(id)`, 8 lowercase hex | Truncated hash of a **high-entropy, machine-minted** id. See §6.1 for why the spec'd salt is omitted. |
| `epoch`, `seq`, `attempt` | small integer | key-rotation epoch, op sequence, retry count |
| `op_kind`, `kind`, `result`, `mode`, `tier`, `provider`, `action_kind`, `view`, `aead_alg`, `sig_alg`, `storage`, `blobs` | enum string | structural, not content |
| `n_ops`, `n_chunks`, `n_bytes`, `n_devices`, `n_docs`, `n_streams`, `n_imported`, `n_exported`, `n_retained`, `n_dropped`, `n_total`, `n_versions`, `n_wanted` | counters | |
| `lat_ms`, `delay_ms` | durations | |
| `status`, `method`, `endpoint` | HTTP | `endpoint` is the **matched route's own template**, spelled `:id` by the private `templated` in `crates/sunrise-server/src/api/observe.rs`. The request's concrete URI is never consulted, so there is no query string to drop and no segment to guess at. `sunrise_log::templatize_path` sanitises a *raw* path and nothing on this route calls it — see `docs/06-server/observability.md`. |
| `wire_v`, `doc_v`, `crypto_v`, `storage_v`, `from_v`, `to_v`, `app_v` | versions | |
| `bind`, `relay` | socket address / host | The server's own listen address, and the relay hostname §6.2 sanctions as the stand-in for a client IP. |
| `client_net` | IPv4 `/24` or IPv6 `/48` prefix | A client address truncated to the finest prefix §6.2 permits. Written only by the relay's rate-limit refusal, `srv.ratelimit.rejected`. |
| `err_code`, `err_kind`, `retryable`, `cause` | error envelope | §5 |
| `trace_id`, `span_id` | W3C trace and span ids, lowercase hex | The OpenTelemetry trace a record was written in (§4). Ids, not entities: carved out of the `_id` rule by name. |
| `field` | registry field name | A field of an entity's schema (`title`, `state`), on `core.merge.conflict`; `unknown` for one this build does not declare. The name, never the value. |
| `build`, `loc` | commit string, `file:line:column` | The build a binary passed to `sunrise_log::init`, and where a panic happened; written by the panic hook (`core.panic`, §10). |
| `ev`, `message` | envelope | §3 |

### How this is enforced

One control and one optional guard, both in `crates/sunrise-log`. §6.3 records
why the allowlist, not the wrapper, is the control.

1. **`RedactionLayer` is the control: it closes the field-name path.** The
   layer checks every field name on every event from a `sunrise_*` target
   against the allowlist above and **vetoes the whole event** if one is
   unrecognised (`Layer::event_enabled` is `AND`-ed across the stack, so a
   `false` suppresses it for every layer beneath). In debug builds the default
   is to panic naming the field, so an unvetted name fails CI rather than
   shipping; in release it drops the record and bumps a counter. Losing a log
   line beats leaking a task title. It holds for every value, wrapped or not,
   which is why it is the control.

2. **`Plain<T>` is an optional guard on the value path.** It implements no
   `Display`, no `serde::Serialize`, and no `tracing::Value`, and its `Debug`
   prints the fixed string `Plain<…>`. So `info!(title = plain)` and
   `info!(title = %plain)` do not compile, and `info!(title = ?plain)` records
   `Plain<…>`. There is no tracing path that renders the payload.
   `crates/sunrise-log/tests/redaction.rs` drives random payloads through every
   one of those paths and asserts the sink saw the marker and not one byte of
   the payload. It protects only a value someone chose to wrap, and no crate
   outside `sunrise-log` wraps one today; a value that was `.expose()`d, or was
   never wrapped, is the layer's to catch.

Neither covers `message`. A format string is arbitrary text by construction;
keeping plaintext out of it is review's job. The `.expose()` CI grep helps only
where a value was wrapped in `Plain<T>` to begin with.

`RedactionLayer` does not gate spans: `on_new_span` has no veto and a span
cannot be rewritten once created. Span field names are gated at the source
instead. `crates/sunrise-log/tests/event_catalog/` reads every
`tracing::*_span!` and `tracing::span!` call in the files compiled into a
shipped target and fails, naming the file, the span and the field, on a span
field name outside the allowlist above. It refuses a span it cannot read, and
refuses `#[instrument]` outright, since that attribute records the function's
arguments as span fields without naming them. `mise run log-fields` runs it.
`Plain<T>` still guards a wrapped span field value.

### 6.1 Email addresses

Email is **never** logged anywhere. When a diagnostic needs to identify a user
across logs, use `account_h`: the first 4 bytes of `BLAKE3(account_id)`, 8
lowercase hex characters (`sunrise_server::logging::account_h`).

**The salt in the original construction is omitted, deliberately.** Its job was
to stop a *low-entropy* identifier — an email address — from being recovered by
brute force. Sunrise account ids are not that: `Store::resolve_account` mints
them as 16 random bytes with no relation to the OIDC subject or the email, so
there is nothing to enumerate. What a salt would still have bought is
preventing a client-side and a server-side hash of the same account from being
joined without the operator's help; clients hash their *own* ids under a
device-local salt, so that join is already unavailable. The same reasoning
covers `stream_h` and the other entity hashes, which are also 16 random bytes.

If an id ever becomes derivable from user-supplied input, this stops holding
and the salt has to come back.

### 6.2 IP addresses

- Server access logs: the request span records method and templated endpoint
  and **no client address**, which is stricter than the `/24` / `/48`
  truncation this section allows. The one record that carries an address is
  the rate limiter's refusal, `srv.ratelimit.rejected`, and it carries the
  truncation as `client_net` and nothing finer — enough to tell two refused
  clients apart, not enough to name one. The address it truncates is the one
  the limiter keyed on: the socket peer, or the client a trusted proxy named
  (`[server] trusted_proxy_hops`).
- Client logs: never log the device's own IP. Connection diagnostics use the
  relay hostname (`relay`), which `sunrise_cli::livesync::relay_host` reduces
  from the configured URL — dropping any credentials and query string with it.

### 6.3 CI enforcement

**Which defence is the control.** The `RedactionLayer` allowlist is. `Plain<T>`
is an optional guard a crate may adopt for a value it wants kept out of the
value path by the type system. The wrapper was first specified as the control,
but no crate outside `sunrise-log` wraps a value in it, while every event from
a `sunrise_*` target passes through the layer. A guarantee that rests on a type
nobody uses is not a guarantee, so the allowlist is what this section enforces
and what a new logging site must satisfy. `Plain<T>`, its tests, and the grep
below stay, so that a crate that does adopt the wrapper gets its escape hatch
policed. Adopting it at the plaintext boundaries instead would be a separate
change, and would make it a second control, not a replacement for the layer.

The `log-redaction` job in `.github/workflows/ci.yml` greps
`\bplain[a-z_]*\.expose[[:space:]]*\(` across the `src` tree of every crate
that emits log records — today `sunrise-log`, `sunrise-server`, `sunrise-cli`,
`sunrise-storage`, `sunrise-core`, `sunrise-sync` — plus any `telemetry/`,
`logging/`, or `observability/` module in any crate. **A crate that starts
logging must be added to that list.** It runs through
`.github/scripts/grep-gate.sh`, which fails if none of the paths exist, so the
gate cannot degrade to a silent no-op the way its predecessor had (it searched
`packages/sunrise-log/src`, which never existed, and two glob patterns that
matched nothing).

Alongside it:

- `crates/sunrise-log/tests/redaction.rs` — property tests over both defences
  above, asserting on the bytes a sink received.
- `crates/sunrise-log/tests/event_catalog/` — every event name emitted from
  shipped source is grammatical and catalogued in
  [`log-events.md`](./log-events.md), and every **field name** those events
  carry is on the §6 allowlist, so the record the catalogue promises can reach
  a subscriber at all.
- `crates/sunrise-log/tests/record_schema.rs` — live records validate against
  `schemas/log-record.v1.json`, and every top-level key is either the fixed
  envelope or an allowlisted context key.
- `crates/sunrise-server/src/api/observe.rs` (in-module) — real requests through
  the real router: no `?access_token=`, no full entity ids, every field
  allowlisted. It builds the service from inside the crate, through the
  `pub(crate)` `api::testing::Client`.
- `crates/sunrise-server/tests/logging.rs` — **the same guarantee over the
  public surface**, `ServerState::new` plus `sunrise_server::build_service`,
  which is the assembly an operator's deployment actually has. It did not
  survive [ADR-0021](../11-adr/0021-kynos-openapi-server.md)'s port and was
  restored afterwards, so the MUST this section states is met at two levels —
  the in-module suite is not a stand-in for it.

**Not implemented:** the custom `sunrise::log_plaintext` clippy lint (a
type-aware lint needs a `dylint` driver, and `Plain<T>` having no `Value` impl
makes the compiler reject the same code with a plain type error), and the
TypeScript `lint:logging` rule (there is no TypeScript logging surface —
ADR-0010's Bun server does not exist).

---

## 7. Per-package responsibilities

The catalogue lives in [`log-events.md`](./log-events.md), split into what is
**implemented** and what is **reserved**. It is the contract, and it is checked:
`crates/sunrise-log/tests/event_catalog/` fails if any event emitted from
shipped source is missing from it. Which files count is taken from
`cargo metadata` and the compiler's own dep-info rather than from a directory
walk.

Implemented today: `sunrise-server` (startup, request lifecycle, auth outcome,
sync session and SSE stream lifecycle, relay fan-out), `sunrise-storage` (migrations),
`sunrise-core::sync_driver` + `sunrise-cli::livesync` (session lifecycle,
backoff), `sunrise-cli` (startup, dev pairing), `sunrise-core`'s merge fold
(concurrent field conflicts), `sunrise-core-bindings` (the Apple apps' startup
line), and `sunrise-log` itself (a panic, from every binary that installs it).

Deliberately not implemented, with reasons, in the catalogue's *Reserved*
section: the `crypto` hot path, per-transaction storage events, per-keystroke UI
events, quota and push (no such features), and integrations (no provider).

---

## 8. Sinks

`tracing-subscriber` calls this the writer; the binary picks one at startup via
`sunrise_log::init`.

| Destination | Format | Who uses it |
|---|---|---|
| `stderr` | NDJSON | `sunrise-server`. `SUNRISE_LOG_FORMAT=pretty` switches to a human line — **dev builds only**; a release binary refuses the request and stays on NDJSON, because release output is something a pipeline parses. |
| file | NDJSON | `sunrise-cli`. `$XDG_STATE_HOME/sunrise/log/sunrise-cli.ndjson`, defaulting to `~/.local/state/sunrise/log/`; override with `SUNRISE_LOG_FILE`. **A command-line client cannot log to either standard stream**: stdout is its contract (`sunrise export … \| jq` has to work) and stderr is where it talks to the human running it. If the file cannot be opened the CLI runs with no logging at all — falling back to stderr would trade a missing log for corrupted output. |
| file | NDJSON | The macOS and iOS apps, through `sunrise-core-bindings`' `init_logging`, which each app calls first thing at launch with its log directory: `sunrise.ndjson` in `~/Library/Logs/Sunrise/` for the Release app and `~/Library/Logs/Sunrise Dev/` for a Debug build on a Mac (the app is not sandboxed, ADR-0031, so this is the user's own Library and Console.app lists it), and `Library/Logs/Sunrise/` (or `Sunrise Dev/`) inside the app's container on iOS. Help → Export Diagnostics… on the Mac, and Settings › About › Export diagnostics… on iOS, zip that directory with the build report and the vault's migration history. A file that cannot be opened leaves the app running with no log. |
| capture | NDJSON | Tests (`sunrise_log::Capture`), so assertions are on the exact bytes a sink would receive. |

**Rotation** is a size roll at 16 MiB (`max_bytes`) keeping a fixed number of previous
generations (`<name>.ndjson.1`, the newest, to `<name>.ndjson.<keep>`, shifted up one on each
roll): one for the CLI, whose runs are short, and five for the apps, which run for weeks and whose
log is read after the fact (`sunrise_log::writer::{DEFAULT_KEEP, APP_KEEP}`). A runaway loop
costs at most `(keep + 1) × max_bytes` plus one record per generation on disk (the record that
crosses the cap is written whole before the roll) rather than a partition. Not gzipped, not time-based, no 14-day retention sweep — see the
throttling note in §9 for why the size cap is the part that had to exist.

There is no `ring` or `remote` sink; [ADR-0010](../11-adr/0010-logging-strategy.md#what-we-give-up) records why they were removed.

---

## 9. Throttling and rate limits

**Not implemented.** The original spec mandated a token bucket per `(ev, lv)` —
100 tokens, refill 10/sec — with a once-a-minute `log.throttled` summary.
`crates/sunrise-log` implemented it and nothing ever called it.

`tracing` has no equivalent, and reintroducing one under it means a layer
holding a `HashMap` keyed by callsite behind a lock on the emit path. That is a
real cost for a hazard that has two cheaper answers already in place: level
discipline (`EnvFilter`, and the per-event level choices in the catalogue —
`srv.req.end` is `debug` precisely so healthy traffic is silent), and the
16 MiB size roll in §8, which bounds the actual failure mode the throttle
existed to prevent.

What is genuinely given up: a loop spinning at `warn` on the server will fill
stderr as fast as the pipeline reads it, and there is no `n_dropped` counter
to notice it by. If that happens, the bucket comes back as a layer.

---

## 10. Bootstrap

Every binary installs the subscriber as its **first statement**, before
anything that could want to log:

```rust
sunrise_log::init_stderr(BUILD_COMMIT)?;                          // sunrise-server
let _ = sunrise_log::init_file("sunrise-cli", stamp::DESCRIBE);   // sunrise-cli
```

```swift
AppLogging.start()   // macOS and iOS apps: init_logging(logDir, version, build, commit)
```

Each passes the commit it was built from (with `-dirty` for a modified tree),
which the init functions hand to the **panic hook** they install: on a panic,
anywhere in the process, it writes `core.panic` with the location, the
message and that build string, and flushes the log file, before the previous
hook runs and, in a release build (`panic = "abort"`), the process aborts. The
string is passed in rather than stamped into `sunrise-log`, which every crate
that logs depends on and which a stamp would rebuild on every commit.

The Apple apps link the core as a static library with no Rust `main`, so their
equivalent of the first statement is `init_logging`, called from each app's
`init` before the session is built. It is idempotent: a second call does
nothing and succeeds. It writes one `app.start` line with the app's version,
build number and commit, the core's commit, `storage_v` and the protocol
versions.

Both assemble the same stack:

```text
Registry
  └── EnvFilter        (SUNRISE_LOG)
      └── RedactionLayer  (§6 — the allowlist veto)
          └── fmt layer   (NDJSON or pretty, to the §8 destination)
```

| Variable | Default | Notes |
|---|---|---|
| `SUNRISE_LOG` | `info` | Per-target filter directives, `tracing-subscriber` syntax: `info,sunrise_sync=debug`. An unparsable value falls back to the default rather than failing startup. |
| `SUNRISE_LOG_FORMAT` | `ndjson` | `ndjson` \| `pretty`. `pretty` is refused in release builds. An unrecognised value falls back to `ndjson`. |
| `SUNRISE_LOG_FILE` | platform default | File destination for file-logging binaries. |

`SUNRISE_LOG_RING_BYTES` and `SUNRISE_LOG_DIAGNOSTIC` no longer exist; see [ADR-0010](../11-adr/0010-logging-strategy.md#what-we-give-up).

A log call made before `init` is dropped by `tracing`'s no-op default
subscriber — which is why `init` goes first rather than being defended against.
Calling it twice returns `LogError::AlreadyInitialized`; `tracing` allows only
one global dispatcher.

A release build strips its symbols. The Apple xcframework's Rust code is built
with line tables (`apple-xcframework`), so the app's dSYM, which
`macos-install-release` keeps with the archive in
`~/Library/Developer/Xcode/Archives/`, symbolicates a Rust frame of a crash
report to a file and line.

---

## 11. Tests

| Test | What it holds |
|---|---|
| `crates/sunrise-log/tests/redaction.rs` | Property tests over both §6 defences, against the real subscriber stack, asserting on captured sink bytes. |
| `crates/sunrise-log/tests/event_catalog/` | Every event emitted from shipped source is grammatical and catalogued, and every field name it carries is allowlisted. File set from `cargo metadata` + dep-info; the test's module doc enumerates what it does not cover. Because the file set is dep-info, it sees only what has been compiled: run it as `mise run log-fields`, which builds every target first, or as part of `mise run rust-test`. |
| `crates/sunrise-log/tests/record_schema.rs` | Live records validate against `schemas/log-record.v1.json`; every top-level key is envelope or allowlist. |
| `crates/sunrise-server/src/api/observe.rs` (in-module) | Real requests through the real router, reached through the `pub(crate)` `api::testing::Client`: no `?access_token=`, no full entity ids, every field allowlisted. `the_query_string_never_reaches_the_log`, `an_opaque_path_segment_is_templated`, `request_records_carry_status_and_latency`, `every_server_field_survives_the_redaction_allowlist`. |
| `crates/sunrise-server/tests/logging.rs` | The §6.3 MUST, over the *public* surface (`ServerState::new` + `sunrise_server::build_service`): `a_bearer_in_the_query_string_and_in_the_header_both_stay_out_of_the_log`, `a_signed_request_that_is_refused_logs_no_signature_bytes`, `the_request_records_carry_the_catalogued_shape`, `healthy_traffic_is_silent_at_info`, `the_refusal_records_survive_redaction_and_carry_their_cause`. |
| `crates/sunrise-cli/tests/logging.rs` | Records reach the file destination and parse as NDJSON; the log directory is created on first run; relay URLs are reduced to a host. |
| `crates/sunrise-log/tests/panic_hook.rs` | A panic on another thread writes `core.panic` with its location, message and build to the installed file; a second `init` leaves the first hook in force. |
| `crates/sunrise-core-bindings/tests/init_logging.rs` | `init_logging` writes one `app.start` with every build field, and a second call is a no-op. |
| `crates/sunrise-core/src/engine/tests/conflicts.rs` (`a_concurrent_field_conflict_is_logged_without_its_values`) | Both replicas of a concurrent field conflict log `core.merge.conflict` with the field and the winning side, and no value. |

There is no per-package conformance triple or `log-conformance` target; [ADR-0010](../11-adr/0010-logging-strategy.md#what-we-give-up) records what replaced it.
