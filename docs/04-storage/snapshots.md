---
status: accepted
---

# Storage — Snapshots

A snapshot is a whole, encrypted copy of the vault, kept in the vault's own
directory, that can be checked, opened read-only and put back. They exist so
that damage to `vault.db`, a bad migration or a mistaken edit is never fatal:
there is always a recent copy, and a way to prove it is sound.

Code: `crates/sunrise-storage/src/snapshot.rs` (files, read-only open,
verify), `snapshot/retention.rs` (what is kept),
`crates/sunrise-core/src/core/vault_snapshot.rs` (the API, the daily
snapshot, the read-only `Core`).

## Layout

```
$VAULT/snapshots/
├── <id>.db       # the vault, VACUUM INTO under its own SQLCipher key, rollback-journal mode
├── <id>.json     # the sidecar, written last
└── <id>.blobs/   # a hard link to every attachment chunk, laid out as blobs/ is
```

`<id>` is `<UTC time>-v<storage_v>-<kind>`, for example
`20261215T103000Z-v61-daily`; a second snapshot in the same second gets `-2`.
The sidecar holds:

| Field | Meaning |
|---|---|
| `kind` | `daily`, `manual` or `pre-migration` |
| `created_at`, `created_at_ms` | When, RFC 3339 UTC and Unix ms |
| `storage_v` | The copy's `STORAGE_V`; a pre-migration snapshot's is the old one |
| `size`, `sha256` | Of `<id>.db`; SHA-256 in lowercase hex |
| `op_log_high_water` | The largest op-log row id in the copy |
| `build_commit` | The build that took it |
| `blob_chunks` | How many chunks `<id>.blobs/` holds |

A snapshot with no sidecar is one a crash cut short: it is never listed, and
the next prune deletes it. Shared Streams' replicas (`shared/`) are not in a
snapshot; the relay can rebuild them.

### Attachments

Chunks are content-addressed and immutable: `BlobStore::put_chunk` writes a
temporary file and renames it over the name, and blob GC and cache eviction
only ever unlink. So a snapshot hard-links every chunk present when it is
taken (a superset of the ones it references) into `<id>.blobs/`. A link costs
no space, and keeps the snapshot's bytes whatever later happens to `blobs/`:
deleting the live name drops one link, and a rewrite replaces the name, not the
inode. On a file system without hard links each chunk is copied instead.

## When snapshots are taken

- **Daily**, at open and on the sync driver's tick, when more than 24 hours
  have passed since the newest daily one. On the tick it runs right before
  op-log compaction, so a snapshot always predates the ops compaction folds
  away ([ADR-0059](../11-adr/0059-client-op-log-compaction.md)). A daily
  snapshot that fails is logged (`core.snapshot.failed`) and never fails the
  open.
- **Pre-migration**, by the open that migrates the account vault, before it
  does ([`migrations.md`](./migrations.md) §Migration rigor rule 2). One that
  cannot be written stops the migration.
- **Manual**: Settings → Data → **Snapshot now**, or `sunrise snapshot create`.

## Retention

After each daily or manual snapshot the core prunes `snapshots/`, and nothing
outside it:

- daily: the newest of each of the 7 most recent days, 4 most recent ISO
  weeks and 6 most recent months that have one (buckets with a snapshot, not
  calendar ones, so a device that was off keeps its history);
- pre-migration: every one from the last 90 days;
- manual: never pruned.

`retention::to_prune` is a pure function of the list and the time; its test
prunes a year of daily snapshots day by day.

## Verifying

`Core::verify_snapshot`, `sunrise snapshot verify <id>`, or **Verify** in
Settings → Data runs, on the file opened read-only:

1. `PRAGMA quick_check`;
2. `PRAGMA cipher_integrity_check`, SQLCipher's HMAC check of every page;
3. SHA-256 of the file against the sidecar.

Every failure is reported. The digest is SHA-256, not the protocol's BLAKE3,
because it is for a person: a copy anywhere can be checked without Sunrise,

```
shasum -a 256 20261215T103000Z-v61-daily.db
grep sha256 20261215T103000Z-v61-daily.json
```

and the two must match. The page checks need the vault's key, so only Sunrise
can run them.

## Opening one read-only

`Core::open_snapshot` (UniFFI `SunriseCore.openSnapshot`, the CLI's global
`--snapshot <id>`, Settings → Data → **Open read-only…**) opens a snapshot as
a `Core` beside the live vault:

- the file is opened `SQLITE_OPEN_READ_ONLY` under `PRAGMA query_only`; no
  lock is taken, nothing is migrated, synced or compacted, and the file's
  bytes and mtime are unchanged afterwards;
- every `Command`, and sync, compaction, rebuilds and attachment writes, fail
  with `CoreError::ReadOnlySnapshot`;
- a snapshot from an older build is migrated in a temporary copy, deleted when
  the view closes; one from a newer build is refused with `StorageVTooNew`. If
  the search indexes changed layout since, the first search writes them again
  in that copy.

## Restoring

`Core::restore_snapshot` (`sunrise snapshot restore <id>`, UniFFI
`restore_vault_snapshot`) needs the vault closed, and takes its lock. It moves
`vault.db` and its `-wal` aside to `vault.db.replaced-<n>`, copies the
snapshot into place (the snapshot stays), and links its chunks back into
`blobs/` where they are missing. Nothing is deleted. The next open migrates a
restored older snapshot, under a pre-migration snapshot of its own.

What the restore moved aside still matters: it holds ops this device signed
after the copy was taken, and other devices may hold them too. The restore
names it in `vault.db.replaced-by-restore`, and the next open
([ADR-0079](../11-adr/0079-a-restore-never-reuses-a-sequence-number.md)):

1. raises `own_seq_floor` above every sequence number that file had used, so no
   later edit is signed at a position another device already holds, and takes
   the Stream keys the file held;
2. replays that file's ops, those still waiting for a key included, and queues
   again what was never sent.

If that file cannot be read, or there was no `vault.db` to move, the device
skips far ahead instead and gets the ops it is missing from the relay.

So **in a vault that has synced, a restore repairs the file and does not undo
edits**. To get old content back, open the snapshot read-only and copy from
it. A vault that has never synced goes back to the snapshot and stays there.
