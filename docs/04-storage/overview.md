---
status: accepted
---

# Storage — Overview

Each device persists three things:

1. **Op log** — the canonical, append-only history of all ops the device has produced or received.
2. **Materialized state** — denormalized current view of the domain entities, kept in sync with the op log; used for fast queries.
3. **Blob store** — encrypted attachment chunks.

These are bundled into a single **Vault** directory.

```
$VAULT/
├── vault.db                        # SQLite (SQLCipher): ops + materialized state + FTS index
├── core.lock                       # single-writer lock
├── core.lock.owner                 # pid//owner of the held lock
├── vault.db.pre-v<N>.bak …         # upgrade and rebuild backups, and .replaced-<n> (see migrations.md)
└── blobs/
    └── 0a/0a3f…/<chunk_idx>.bin    # ciphertext chunks, keyed by 16-byte blob_id
```

## Why one SQLite for both ops and state

- Atomic transactions across op insertion and materialized state update — no two-store reconciliation.
- One file to back up, restore, or move.
- SQLCipher provides whole-database encryption with low overhead.

## Why encrypted-at-rest *and* op-level encryption?

The op envelope is encrypted (per [`../03-crypto/data-encryption-format.md`](../03-crypto/data-encryption-format.md)) for transport. The vault DB is *also* encrypted at rest because:

- The materialized state (decrypted entities) is in the DB.
- We don't want a stolen-disk image to reveal anything without the OS-keystore-protected wrapping key.

## Vault paths per platform

| Platform | Vault root |
|---|---|
| macOS | `~/Library/Application Support/Sunrise/<account>/` |
| Linux | `${XDG_DATA_HOME:-~/.local/share}/sunrise/<account>/` |
| Windows | `%LOCALAPPDATA%\Sunrise\<account>\` |
| iOS | App container `Library/Sunrise/` (excluded from iCloud, included in iOS device backup if user opts in) |
| Android *(not built, [ADR-0027](../11-adr/0027-v1-self-host-first.md))* | `Context.filesDir/sunrise/<account>/` (private) |
| Web *([ADR-0055](../11-adr/0055-web-wasm-core.md))* | OPFS: `vault.db` in plaintext SQLite, with the vault root stored beside it; no sync and no attachments yet |
| CLI | `$SUNRISE_VAULT`, default `~/.sunrise/vault` (`~/.sunrise-dev/vault` for a debug build) |

## Multi-account

A single device may host multiple accounts (work + personal). Each account is a separate Vault with its own keys.

## Sub-specs

| Spec | Topic |
|---|---|
| [`local-database.md`](./local-database.md) | SQLite schema for materialized state |
| [`op-log.md`](./op-log.md) | Op log table layout and access patterns |
| [`blob-store.md`](./blob-store.md) | Encrypted blob layout |
| [`compaction.md`](./compaction.md) | When and how the op log shrinks |
| [`migrations.md`](./migrations.md) | Migration framework |
| [`export-format.md`](./export-format.md) | Vault export format |
