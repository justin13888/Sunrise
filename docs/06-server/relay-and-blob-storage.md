---
status: accepted
---

# Relay and Blob Storage

> **Implementation status.** The self-host single-binary path is built and is
> the default: one SQLite database (`store/` + `relay_log/`) and a
> local-filesystem blob root (`api/blobs/` over the `BlobBackend` trait, whose
> one implementation, `blob::fs::FsBlobs`, keeps chunks in
> `sunrise_private_file::BlobStore`). Several relay nodes over one Postgres database
> are built as an opt-in (`store/postgres/`); there is no object store, and the
> "managed" sections below describe a deployment that does not exist. Sections
> that describe built behaviour are marked **(implemented)**.
>
> [ADR-0062](../11-adr/0062-relay-scale-out-storage-seam.md) is the design of
> record for the scaled deployment: the four storage traits, the `LISTEN/NOTIFY`
> fan-out, shared sessions, and the order they are built in. `MetadataStore`
> (`crates/sunrise-server/src/store/metadata.rs`) and `SessionBackend`
> (`crates/sunrise-server/src/sync_session.rs`) each have their SQLite or
> in-process implementation and a Postgres one (`store/postgres/`), and the
> fan-out bus is the hub's `LiveFeed` seam with its Postgres `LISTEN/NOTIFY`
> implementation (`store/postgres/fanout.rs`). `BlobBackend`
> (`crates/sunrise-server/src/blob/mod.rs`) has its filesystem implementation
> and an S3-compatible one (`blob/s3/`, `[blobs] backend = "s3"`).

## Relay model

As built, the server stores op envelopes per **`(account_h, stream_id)` channel**
— not per `(stream_id, target_device_id)` — and there is no per-target queue and
no ack-driven removal. Devices subscribe with per-originating-device cursors;
the server replays what the cursors do not already cover, in `relay_frames.id`
order, and drops a frame from the log only when a retention bound evicts it.
The account half of the channel key is derived server-side from the verified
token, never taken from the client, which is what makes cross-tenant
subscription impossible rather than merely discouraged.

### A second account reads through a viewer grant (implemented)

One exception, and it is still never the client's word: a session may read
**another account's** channel through a viewer grant
([ADR-0074](../11-adr/0074-a-viewer-reads-a-shared-stream-through-a-relay-grant.md),
[`api.md`](./api.md) §Viewer grants). The owner registers the grant on one of
its Streams under a claim token; the first other account to present the token
is bound to it; a subscription that names the grant is routed to
`(account_key(owner), stream_id)` — the relay reads the owner from the grant
row, not from the request. Replay, cursors, resume ids, gap reports and live
fan-out are the same machinery on the owner's channel (`Session::channel`).

- **Reads only.** `POST /sync/ops` always appends to the caller's own channel,
  so a viewer's op never reaches the owner's.
- **Checked three times.** At subscribe, when `GET /sync/events` opens, and on
  every `device_recheck_ms` tick of an open stream. A grant withdrawn by either
  party, expired, or gone with an erased account refuses the subscribe or ends
  the stream with `RELAY_GRANT_REVOKED`.
- **Not the confidentiality boundary.** The relay grant decides whom the relay
  hands ciphertext and metadata to. What keeps contents from anyone is the
  Stream key, sealed to the recipient's identity by the owner's device, and
  the rotation that seals the next epoch to everyone but a revoked recipient.
- **The owner's snapshot and blobs, through the same grant.**
  `GET /snapshots/{stream_id}?grant=…` answers the owner's pin for that
  Stream, so a viewer whose cursor fell behind retention resolves its
  `SYNC_CURSOR_GAP` from it, and `GET /blobs/{blob_id}/chunks/{idx}?grant=…` reads the
  owner's blob tree (`account_key(owner)`), for the record and for the Stream's
  attachments. The grant is checked first and refused with the same
  `403 RELAY_GRANT_REVOKED` whatever the case, so neither read says which
  grants exist or which blobs the owner holds. Blobs are filed by account and
  content address, never by Stream, so a grant reaches the owner's blobs by
  id: the id travels only inside sealed ops, and any other Stream's
  ciphertext is under a key the viewer was never sealed
  ([#1322](https://github.com/justin13888/Sunrise/issues/1322)).
- **A publish wakes the viewers.** A fresh batch the owner publishes queues a
  push wake for the account of every grant in force on that Stream, beside
  the owner's own account, so a viewer's devices with no stream open learn of
  it the way the owner's other devices do.

## Storage layout (managed — design target, not implemented)

| Storage | Contents | Backend |
|---|---|---|
| Op metadata | the `relay_frames`, `relay_frame_heads`, `relay_evicted` and `relay_batches` rows the SQLite log holds today | Postgres |
| Op envelopes | encrypted frame bytes, one op batch each | Postgres, in the same row as their metadata (ADR-0062 §1: the append stays one transaction) |
| Per-device cursors | `(stream_id, device_id, last_acked_seq)` | Postgres |
| Account & device records | `(account_id, email, devices, …)` | Postgres |
| Sync sessions | the `Session` row, keyed by `BLAKE3(session_id)` | Postgres (ADR-0062 §3) |
| Blobs | encrypted attachment chunks | S3-compatible object store (keys: `blobs/<account_h>/{pending,committed}/…`, ADR-0062 §7) |
| Push tokens | per device | Postgres; at-rest encryption is the operator's (ADR-0062 §6) |

## Storage layout (self-host single-binary — implemented)

- Accounts, devices, push tokens, **and the op envelopes themselves** → one
  SQLite database. Op frames are rows in `relay_frames`, not files: see the
  next section.
- Blobs → local filesystem under the blob root, per account.
- No S3, no Postgres, no Redis. The opt-in Postgres backend keeps the same
  tables, in Postgres's dialect, under its own migration history
  (`store/postgres/migrations.rs`).

### What the relay database actually holds (implemented)

`Store::open` applies the database key when one is configured, sets the
connection pragmas described under
[Schema versions and pragmas](#schema-versions-and-pragmas-implemented), runs a
bounded `PRAGMA quick_check`, and migrates the schema, and **nothing else**.

**Encryption at rest is the operator's choice, off by default.** With
`[storage] encrypt = true` and a `key_file`, the whole file is
SQLCipher-encrypted under that 32-byte raw key, header included
([ADR-0060](../11-adr/0060-relay-database-encryption-at-rest.md),
`crates/sunrise-server/src/store/cipher.rs`). The key comes from a file the
operator holds outside the data dir, never from anything inside it, unlike the
*client* vault, whose key `sunrise_storage::db` derives as
`BLAKE3.derive_key("sunrise.sqlcipher_key.v1", vault_root)`. Without it, the
file is a plain SQLite database, readable by anyone who can read the data dir.
Either way the running relay reads every column below: encryption protects the
file and its backups, not the data from the process that serves it.

What the database holds, stated plainly rather than left to inference. The
**Form** column is the value as the relay stores it; with encryption on, all of
it is under the database key at rest:

| Stored | Form | Notes |
|---|---|---|
| `accounts.email` | **plaintext** | the IdP's `email` claim, refreshed on each login |
| `accounts.oidc_iss` / `oidc_sub` | plaintext | the IdP's identifiers for the user |
| `accounts.recovery_blob` | ciphertext | opaque; written by `POST /accounts`, served back by `GET /accounts/me/recovery_blob` behind an OIDC step-up. Write-once: a differing blob is `409`, not a silent overwrite |
| `devices.nickname`, `devices.platform`, `devices.app_version` | **plaintext** | user-set name and client-reported platform/version |
| `devices.device_pub_s` / `device_pub_d` / `device_cert` | public keys | |
| `push_tokens.token` | **plaintext** | see [`push-notifications.md`](./push-notifications.md) |
| `relay_frames.bytes` | **verbatim ciphertext** | the wire frame as received, alongside `n_bytes`, `created_ms` and `n_ops` (how many ops the batch carries, which `sunrise_sync_ops_delivered_total` adds on replay) |
| `relay_frames.account_h` | BLAKE3-truncated | first 16 bytes of `BLAKE3(account_id)`, derived server-side from the verified token — never from the client |
| `relay_frames.stream_id` | **raw 16-byte id** | as the subscriber named it |
| `relay_frame_heads.device_id` | **raw 16-byte id** | read from the envelope's cleartext routing header |
| `account_delete_tokens.token_h` | BLAKE3 | of a pending deletion phrase; the phrase itself is never stored |
| `blob_tombstones` | **raw ids** | blob key, stream id, publishing device and `seq` of the removing op, as `DELETE /blobs/{blob_id}` named them, and when it was marked, confirmed, taken by a pass and collected, and last restored. A blob that was restored keeps a row for `gc_grace_days`, with no removal in it. |
| `committed_blobs` | **raw ids** | per account, each readable blob's key and its ciphertext size, which `sunrise_blob_storage_bytes` sums |
| `device_cursors` | **raw ids** | per device, stream and originating device, the `seq` it declared applied on `POST /sync/subscribe`; a Stream read through a viewer grant declares none |
| `viewer_grants` | **raw ids**, account ids, a hash | per grant, its random id, the owning account, the owner's `stream_id`, the BLAKE3 of the claim token (never the token), the recipient account once claimed, the expiry, and when it was made and claimed: the sharing graph at account granularity (ADR-0074) |
| `last_backup` | nothing personal | one row: when `admin backup` last succeeded and how long it took. SQLite only |

So the channel namespace is hashed and the routing ids inside it are not. The
`id_h` truncation in `logging/mod.rs` is applied to **log output**, not to
storage; do not read a log line's 8-hex `stream_h` as the stored form.

`relay_frames.bytes` is stored exactly as received: the relay parses the
cleartext routing header via `sunrise_cbor::decode_envelope_header` and nothing
more. It cannot do more — `sunrise-server` has **no `sunrise-crypto`
dependency**, and `EnvelopeHeader` has no payload field, so the
non-responsibility is enforced by the dependency graph.

### Schema versions and pragmas (implemented)

The schema is a numbered, append-only list of migrations in
`crates/sunrise-server/src/store/migrations/mod.rs`, and the database records
how far along it is in `PRAGMA user_version`. On open, `Store::open`:

1. with a key configured, encrypts a plaintext file in place, once, keeping
   the original as `sunrise.db.pre-encryption` (ADR-0060 §4); then applies the
   key before any other statement, and refuses a file it does not open
   (`WrongKey`), or an encrypted file with no key configured (`KeyRequired`),
   both exit 78;
2. sets `busy_timeout` (`[storage] busy_timeout_ms`, default 5 s), so even the
   next read waits out another process's lock rather than failing on it;
3. reads `user_version` and refuses a database above the binary's newest
   migration, or below zero, with `StoreError::SchemaTooNew`. Nothing has
   written to the file at this point, and nothing does: the binary exits 78;
4. sets `journal_mode = WAL`, then `synchronous = NORMAL` if WAL took, or
   `FULL` if it did not (a filesystem without shared memory keeps its rollback
   journal and logs `srv.store.wal_unavailable`), then `foreign_keys = ON`;
5. runs `PRAGMA quick_check` under a 10 s watchdog and logs
   `srv.store.quick_check`, starting regardless of the result;
6. applies every migration above the database's version, each in its own
   `BEGIN IMMEDIATE` transaction that also writes the new `user_version`, so a
   crash leaves the old schema at the old version or the new schema at the new
   one, and two processes opening one file cannot both apply a step.

| Migration | What it does |
|---|---|
| 0001 `baseline` | The `accounts`, `devices`, `push_tokens` and `relay_*` tables, as every pre-versioning release created them. Still `CREATE … IF NOT EXISTS`, so a database those releases wrote, which is at version 0, adopts it without change. |
| 0002 `devices_vault_device_id` | Adds `devices.vault_device_id` where a database predates it, then the `devices_by_vault_id` index. |
| 0003 `account_and_blob_deletion` | Adds `accounts.delete_requested_at_ms` and the tables deletion keeps: `account_delete_tokens`, `blob_tombstones`, and `device_cursors` (the cursors each device declared on subscribe, which a tombstone's quorum reads). Each cascades from its account or device row. |
| 0004 `relay_frames_n_ops` | Adds `relay_frames.n_ops`, the ops each stored frame carries, and counts them for the frames already stored by reading each frame's op list (the same depth the publish path reads; no envelope is opened). |
| 0005 `committed_blobs` | Adds the committed-blob ledger, one row per readable blob with its size, cascading from its account. Created empty, because the blobs already committed live on the blob backend, which a migration cannot read; the maintenance pass backfills them from their manifests. |
| 0006 `stream_snapshots` | Adds each Stream's pinned snapshot record (ADR-0068). |
| 0007 `key_bundles` | Adds each account's pinned key bundle (ADR-0069). |
| 0008 `recovery_across_rotation` | Adds each account's identity chain record and the checks left of its replaced recovery blobs (ADR-0070). |
| 0009 `devices_revoked_by_key` | Adds `devices.revoked_by_key` and `devices.revoked_signed_at_ms`, who revoked a device and when they signed it (ADR-0056 §5). |
| 0010 `viewer_grants` | Adds the relay viewer grants, cascading from both the owning and the recipient account (ADR-0074). Created empty. |
| 0011 `last_backup` | Adds the row `admin backup` records its last success in. Created empty. |
| 0012 `tombstone_states` | Adds `blob_tombstones.confirmed_at_ms`, `.collecting_at_ms`, `.collected_at_ms` and `.restored_at_ms`, and `devices.restores_told_at_ms`. A tombstone already there is unconfirmed, and no device has said that it told of its restores. |

A shipped migration is never edited: migration 0001 executes the tenants'
`SCHEMA` constants, so those are frozen with it, and a test builds a database
from a literal copy of the pre-versioning DDL, migrates it, and requires the
same schema a fresh database gets. A schema change is a new entry with the next
number. The Postgres backend keeps the same rules on a list of its own, its
version in a one-row `schema_version` table; its numbers are not these
(ADR-0062 §6).

**The `synchronous = NORMAL` trade-off.** Under WAL, `NORMAL` syncs at
checkpoints rather than at every commit. A crash of the server process loses
nothing, and no crash can corrupt the database, but a power cut or a kernel
crash can roll back the transactions committed just before it. For the relay
that means a frame acknowledged in that window can be gone after a power cut,
when its sender has already dropped it from its outbox. Rollback-journal mode
uses `FULL` instead, because `NORMAL` there can corrupt the file on power loss.
`wal_autocheckpoint` stays at SQLite's default of 1000 pages (about 4 MiB); the
relay's writes are small frames, so the WAL never grows large enough to slow
reads.

All requests still share one connection behind a mutex. With WAL on, moving
reads onto a pool of read-only connections is possible, and is worth doing only once
the request-latency metrics show the shared connection is the bottleneck.

### Durable relay op log (implemented)

As built, the self-host relay keeps op frames in the **same SQLite database** as
accounts and devices (`relay_frames`, `relay_frame_heads`, `relay_evicted`)
rather than as files under `data/ops/`. One file is then the entire server
state, so a `tar` of it is a consistent backup, and an append plus its
retention eviction commit in one transaction — which a file tree plus a
separate metadata row could not give without the 2PC dance the managed
deployment needs.

The in-memory ring in front of it is live fan-out only. The durable log is the
authority for replay, which is what makes two things true that were not before:

- Passing the ring bound is no longer a loss event.
- A **relay restart** no longer loses history. Previously it dropped retained
  frames and eviction watermarks together, so a fresh process could not tell
  "never held it" from "evicted it" and reported *no gap* — a returning device
  was told it was caught up while ops were missing. No client-side change can
  detect that; only the server knows.

Retention is bounded per channel on two axes, enforced on every append:

| Bound | Default | Why |
|---|---|---|
| Age | 30 days | The same window every other retention number here uses. A device gone longer reads each Stream's snapshot record, and asks the others for a key it missed ([ADR-0088](../11-adr/0088-a-device-asks-again-for-a-key-it-lacks.md)). |
| Size | 256 MiB per channel | Bounds the disk by `channels × cap` instead of by uptime. Far above the 16 MiB memory ring, so it binds in practice only for genuinely long-abandoned devices. |

Eviction under either bound raises `evicted_through`, so a cursor below it still
produces the typed `SYNC_CURSOR_GAP`. That error is now rare rather than routine,
and because it is durable, it is *correct*: the server only claims ops are gone
when they actually are. The mark goes to the highest op the device it names has
signed, checked against the key that device is registered with. An op the device did
not sign raises nothing. Where the relay knows no key of the device, or cannot read the
frame, the number the op claims is taken
([ADR-0086 §6](../11-adr/0086-a-device-gives-a-relay-back-what-it-lost.md#6-any-device-tells-it-again-which-devices-are-revoked)).

The check runs under the lock of the append, and a device can send ops with bad
signatures in its own name. So an append that has read 1024 of those stops deleting
once it has freed as many bytes as it added, and the next one goes on. A channel does not
grow past its size bound for it. Frames past the age bound may stay longer, and the
delay grows with the number of bad signatures: a channel full of small ops that have
them can take hundreds of appends, or more, to clear.

## Op write path (implemented)

1. Client `OpBatch` arrives as one `POST /api/v1/sync/ops`, and the handler rebuilds the wire frame from it.
2. Server reads each op's cleartext routing header for `(device_id, seq)`. It
   refuses a batch with an op in another device's name, but verifies **no
   op's signature** here (retention does, before it deletes one), and enforces
   **no quota**. Before that, the handler charges the batch's op count to the
   device's op budget and refuses `429 RATE_LIMITED` past it
   ([`api.md`](./api.md) §Rate limits), which bounds how fast a device writes,
   not how much. Frame size is bounded by the wire protocol's frame cap, not by
   a per-account budget.
3. Server appends the verbatim frame to `relay_frames` in the same transaction
   that enforces the channel's retention bounds and raises `evicted_through`
   watermarks. There is no object store and therefore no 2PC: the append and
   its eviction commit together, which is the point of putting the log in the
   same database.
4. Server fans the frame out over the in-process `RelayHub` to sessions
   subscribed to that `(account_h, stream_id)` channel. There is no pub/sub
   layer, so fan-out reaches only this process's sessions.
5. Server sends `Ack` to originating client.
6. Other connected receivers get the frame. **Disconnected receivers get
   nothing** — no wake-up push is constructed anywhere (see
   [`push-notifications.md`](./push-notifications.md)).

### Blob 2PC (implemented — and not an outbox)

The blob flow is a genuine two-phase commit, fully implemented and
hash-verified, but it is not the Postgres/S3 outbox an earlier draft described.
What `api/blobs/` does:

```
1. POST /api/v1/blobs/init { stream_id, chunk_count, size_bytes }
     → 200 { upload_id = "up_" + 16 random bytes hex,
             chunk_urls = ["/api/v1/blobs/<upload_id>/<i>", …] }
   The per-upload pending area is created eagerly, under
   <blob_root>/pending/<blake3(account_id)[..16] hex>/<upload_id>/,
   with the time it was opened beside the chunks.
2. PUT /api/v1/blobs/<upload_id>/<i>   raw ciphertext chunk → 204
     an upload_id with no pending area (never opened, finalized, or swept)
     → 404 SYNC_OP_INVALID, and nothing is stored
3. POST /api/v1/blobs/finalize { upload_id, content_hash, chunk_hashes }
     a. re-read every pending chunk from disk and re-hash it with BLAKE3;
        a chunk whose digest differs from the client's claim → 400 BLOB_HASH_MISMATCH,
        a chunk that was never uploaded → 409 BLOB_CHUNK_MISSING;
     b. hash the concatenation and compare to content_hash → 400 on mismatch;
     c. lift any tombstone on that content address, or answer 503 while a
        maintenance pass is deleting an earlier copy;
     d. write the chunks under the content address, then the manifest LAST;
     e. record the blob and its size in the committed-blob ledger, and
        best-effort delete of the upload's pending directory.
     → 200 { blob_id = "blb_" + first 16 bytes of content_hash hex,
             size_bytes, chunk_count }
```

The client's hashes are a **claim**; step 3a is the check. `blob_id` is
therefore a content address, not a random id — identical ciphertext converges on
one stored copy *within an account*, and both the pending and committed areas
are rooted at `blake3(account_id)[..16]` so content addressing can never become
a cross-tenant read primitive.

Writing the manifest last is what makes a crash safe: `fetch` reads the manifest
first, so a half-committed blob is invisible rather than short. There is no
`pending` status row. An abandoned upload leaves a pending directory that costs
disk and never correctness, and the maintenance pass (below) removes it once
nothing in it has been touched for `[storage] pending_upload_ttl_hours`
(default 24).

### Concurrent same-`blob_id` (implemented)

`blob_id` is the content address, so two finalizes agreeing on `content_hash`
are writing identical bytes and the second is idempotent by construction — the
same chunks and the same manifest are rewritten, and the response is the same
`200`. A `409 BLOB_FINALIZE_CONFLICT` code does not exist and cannot arise:
disagreeing `chunk_hashes` produce a different `content_hash`, hence a different
`blob_id`, and a `content_hash` that does not match the bytes on disk fails at
step 3b before any commit.

## Op read path (on subscribe / catch-up — implemented)

1. Receiver sends `Subscribe` with per-originating-device cursors, and, for a
   Stream it reads through a viewer grant, the grant.
2. Server calls `Store::relay_replay_after` on the channel — the owner's, for a
   granted Stream — which selects the retained
   frames whose heads are not already covered and reports a `CursorGap` for any
   device whose cursor sits below `relay_evicted.evicted_through`.
3. Server streams the retained frames back verbatim; a gap becomes a typed
   `SYNC_CURSOR_GAP` rather than a silent under-delivery. Frames and their heads
   come from the same SQLite database, so there is no second store to fetch from.

## Durability

- SQLite durability on commit, for the frame and its retention eviction
  together — one transaction, one file. The database runs in WAL mode with
  `synchronous = NORMAL`, so a commit survives a crash of the server process
  but the last few may not survive a power cut; see
  [Schema versions and pragmas](#schema-versions-and-pragmas-implemented).
- Blob chunks are written to a `.bin.tmp`, `sync_all`'d, then renamed into
  place, and the manifest is written last (unsynced), so an interrupted
  finalize leaves an invisible partial rather than a short read.
- On an object store (`[blobs] backend = "s3"`) a chunk `PUT` is confirmed by
  the store before the relay answers (no async fire-and-forget), and the
  manifest is written last, as on the filesystem. The store SHOULD be
  configured for cross-AZ replication.

## Retention

All retention numbers are unified to **30 days** (or shorter):

- Op envelopes: the relay keeps a frame for at most **30 days** from arrival, or less when the channel's count bound evicts it first. This is the current relay retention, set in code by `DEFAULT_MAX_AGE_MS` (`crates/sunrise-server/src/relay_log/append.rs#DEFAULT_MAX_AGE_MS`) and applied on every append; it does not wait on compaction, which is a client-side fold the relay takes no part in ([`../04-storage/compaction.md`](../04-storage/compaction.md) §Server side).
- Op metadata rows: retained at least **30 days**, as above. The relay holds no snapshot: a client keeps its stream's latest snapshot record locally, and no transport carries one between devices yet ([#462](https://github.com/justin13888/Sunrise/issues/462)).
- Blob GC grace: `[storage] gc_grace_days`, default and minimum 30, counted from the deletion. The ciphertext goes at the first maintenance pass an hour after the removal was confirmed, which waits for every device in use ([`api.md`](./api.md) §Blobs). This is independent of post-compaction retention.
- Abandoned uploads: `[storage] pending_upload_ttl_hours`, default 24, measured from the newest file in the upload.
- Deleted accounts: `[storage] account_delete_grace_days`, default 30, from the confirmed deletion to the erasure.
- Cursors: retained for the life of the device.
- Audit (managed): **30 days** (see [`observability.md`](./observability.md)). Self-host default: also 30 days, configurable.

Retention **enforcement** is implemented for the relay op log, the blob store and
deleted accounts. The relay log's append path
(`crates/sunrise-server/src/relay_log/append.rs#relay_append`) applies the log's
two bounds on every append.
The rest is the **maintenance pass**
(`crates/sunrise-server/src/admin/maintenance.rs`). The serving binary runs it
at startup and then every `[storage] maintenance_interval_secs` (default 3600),
and `sunrise-server admin gc --now` runs it on demand. In order, it:

1. Erases accounts whose deletion was confirmed more than
   `account_delete_grace_days` ago (see [`api.md`](./api.md) §Account deletion).
2. Collects the blobs whose removal was confirmed over an hour ago. It takes
   each one first, so that a restore or an upload that arrives meanwhile is
   answered rightly, and removes the manifest before the chunks, so a reader
   stops seeing the blob before any chunk goes.
3. Sweeps abandoned uploads.
4. Under a blob root the operator configured, sweeps per-account directories
   whose account no longer exists and which have been untouched for the upload
   TTL. A crash between an erasure's commit and its file deletion leaves those.

An item that fails is logged as `srv.maintenance.failed` and retried on the next
pass. The rest of the pass continues. Compaction retention, op-metadata retention
and audit retention have no implementation.

The single-binary relay has no Postgres, so there is no `fsync = on` to check;
a Postgres backend's durability settings are its operator's;
`sunrise-server admin doctor` checks what applies instead (see
[`self-hosting.md`](./self-hosting.md) §Testing the install). Relay durability is
governed by the `synchronous = NORMAL` the server sets under WAL, described
under [Schema versions and pragmas](#schema-versions-and-pragmas-implemented).

## Blob storage

| Operation | Detail |
|---|---|
| Init upload | **As built:** server returns N *relative* URLs, `/api/v1/blobs/<upload_id>/<i>`, which it serves itself. Presigned PUT URLs and their 1-hour expiry are the unbuilt managed shape. |
| Upload chunks | **As built:** `PUT` to the relay, 1..=1 MiB per chunk, at most 4096 chunks, 100 MB per blob. |
| Finalize | Client posts `chunk_hashes` — one `BLAKE3(ciphertext_chunk)` per entry, lowercase hex, **64 characters** (32 bytes), plus a `content_hash` over the concatenation. The server re-reads every stored chunk and re-hashes it; a mismatch on any chunk or on the concatenation is `400 BLOB_HASH_MISMATCH`, and a chunk that never arrived is `409 BLOB_CHUNK_MISSING` (see [`api.md`](./api.md)). No ETag shortcut is taken — the check is always a real re-hash. There is no `plaintext_hash` server-side; that's a client-only concept. |
| Download | **As built:** `GET /api/v1/blobs/<blob_id>/chunks/<i>` returns one chunk as `application/octet-stream` from the relay, so a client resumes at the chunk it lacks. `GET /api/v1/blobs/<blob_id>` still returns them all, for `core-v0.2.0`. Presigned GET URLs and their 24-hour expiry are the unbuilt managed shape. |
| Delete | **As built:** `DELETE /api/v1/blobs/<blob_id>` writes a tombstone naming the op that detached the blob. The ciphertext stays readable until the maintenance pass collects it, after `gc_grace_days`, a second request, and word from every device in use. See [`api.md`](./api.md) §Blobs. |

Persisted blob payloads carry the uniform 5-byte magic prefix from [`../10-cross-cutting/protocol-versioning.md`](../10-cross-cutting/protocol-versioning.md) §3, but the server stores opaque bytes and does not introspect.

## Privacy / metadata

The server sees: blob IDs, sizes, upload/download times, per-device access patterns. It does *not* see plaintext, filename, MIME type beyond what the client explicitly sends in opaque metadata ops.

## Failure modes

Rows naming a push provider describe the unbuilt managed deployment. On
Postgres a failed statement or an exhausted pool is the retryable
`503 RELAY_STORAGE_UNAVAILABLE` on a request and a retryable `closed` on a
stream, and a node that loses its notice listener reconnects and re-reads every
subscribed channel. On the single binary every one of these failures is a local
disk or SQLite failure: a write error on the relay log increments
`sunrise_relay_append_failed_total` and the frame is not retained, and a
`rusqlite` error on a REST route becomes `500 FATAL_INTERNAL` with the
underlying error deliberately not reflected to the caller.

| Failure | Behavior |
|---|---|
| S3 outage during write | The blob request answers `503 RELAY_STORAGE_UNAVAILABLE` after at most 30 s per store request; the client retries the chunk or the finalize |
| S3 outage during read | The blob download answers the same retryable `503`; readiness fails its probe |
| Postgres outage | Requests answer `503 RELAY_STORAGE_UNAVAILABLE`, which clients retry; open streams end with a retryable `closed` at their next store read; rate limits admit untracked and log `srv.store.failed` |
| Push provider outage | Push degrades; clients still pull on next foreground |

## Self-host filesystem layout (implemented)

`[storage] data_dir` expands to `<dir>/sunrise.db` and `<dir>/blobs`. Ops are
**not** files — they are rows in `sunrise.db` — and the blob tree is rooted per
account under a BLAKE3 of the account id:

```
<data_dir>/
├── sunrise.db                        # SQLite: accounts, devices, push_tokens,
│                                     #   relay_frames, relay_frame_heads, relay_evicted,
│                                     #   account_delete_tokens, blob_tombstones, device_cursors,
│                                     #   committed_blobs
├── sunrise.db-wal, sunrise.db-shm    # WAL and its index, present while the server runs
├── sunrise.db.pre-encryption         # only after [storage] encrypt was turned on: the
│                                     #   plaintext original, until the operator deletes it
└── blobs/
    ├── pending/<acct_h>/<upload_id>/
    │   ├── opened                      # when init opened it, ms since the epoch
    │   └── blobs/<xx>/<upload_hex>/<i>.bin
    └── committed/<acct_h>/
        ├── blobs/<xx>/<blob_hex>/<i>.bin   # xx = first 2 hex chars of the id
        └── manifests/<blob_hex>            # "<chunk_count> <size_bytes>"; written last
```

`<acct_h>` is `BLAKE3(account_id)[..16]` in hex; `<upload_hex>` and `<blob_hex>`
are the 32-hex bodies of `up_…` and `blb_…`. The inner `blobs/` segment is
`BlobStore`'s own root, which is why it appears under an already-blob-rooted
path. Backup is `sunrise-server admin backup` while the relay runs, or `tar`
of the data dir while it is stopped (or a snapshot mechanism); because the op
log lives in the database, that single file and `blobs/` are the whole relay
state. [`self-hosting.md`](./self-hosting.md) §Backup has the procedure and
§Restore the way back. Blob chunks are client-sealed ciphertext and are not
encrypted again at rest; with `[storage] encrypt = true`, `sunrise.db` is.
