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
├── vault.db.pre-rebuild.bak        # the copy a rebuild or repair runs under, and .replaced-<n> (see migrations.md)
├── vault.json                      # identity card, in the clear (see local-database.md)
├── snapshots/                      # encrypted, verifiable copies of the vault (see snapshots.md)
│   ├── 20261215T103000Z-v61-daily.db
│   ├── 20261215T103000Z-v61-daily.json   # sidecar: kind, time, storage_v, size, SHA-256, …
│   └── 20261215T103000Z-v61-daily.blobs/ # hard links to the chunks it needs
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
- We don't want a stolen-disk image to reveal anything without the OS-keystore-protected wrapping key. The web vault does not have this: a browser has no OS keystore, so its key is stored beside the database, wrapped under the user's passphrase where one is set ([ADR-0087](../11-adr/0087-web-vault-passphrase.md)) and otherwise unprotected.

## Vault paths per platform

| Platform | Vault root |
|---|---|
| macOS | `~/Library/Application Support/Sunrise/vault` for the first vault, `~/Library/Application Support/Sunrise/vaults/<uuid>` for each one added after it. A Debug build uses `Sunrise Dev/` in place of `Sunrise/`, so it never opens the release app's vault (`apps/apple/Sunrise/Identity/VaultLocation.swift`). |
| iOS | The same paths under the app container's `Library/Application Support/` |
| Linux, Windows *(no desktop app yet)* | Only the CLI, below |
| Android *(not built, [ADR-0027](../11-adr/0027-v1-self-host-first.md))* | `Context.filesDir/sunrise/<account>/` (private) |
| Web *([ADR-0055](../11-adr/0055-web-wasm-core.md))* | OPFS: `vault.db`, encrypted with SQLCipher, and beside it the vault root that opens it: wrapped under a passphrase where one is set ([ADR-0087](../11-adr/0087-web-vault-passphrase.md)), and otherwise as it is, so that whoever can read the one can read the other; no sync and no attachments yet |
| CLI | `$SUNRISE_VAULT`, default `~/.sunrise/vault` (`~/.sunrise-dev/vault` for a debug build) |

## Multi-account

A single device may host multiple accounts (work + personal). Each account is a separate Vault with its own keys.

## Sub-specs

| Spec | Topic |
|---|---|
| [`local-database.md`](./local-database.md) | SQLite schema for materialized state |
| [`op-log.md`](./op-log.md) | Op log table layout and access patterns |
| [`blob-store.md`](./blob-store.md) | Encrypted blob layout |
| [`snapshots.md`](./snapshots.md) | Daily, manual and pre-migration snapshots: retention, verifying, read-only opening, restoring |
| [`compaction.md`](./compaction.md) | When and how the op log shrinks |
| [`migrations.md`](./migrations.md) | Migration framework |
| [`export-format.md`](./export-format.md) | Vault export format |
