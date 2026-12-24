---
status: accepted
---

# Blob Store

Blob storage holds attachment ciphertext.

## A blob's two names

A blob has a local name and a relay name.

- **`Attachment.blob_id`** is 16 random bytes the creating device draws before it
  seals anything (`crates/sunrise-core/src/attach.rs`). It names the chunk
  directory on every device, and is part of each chunk's nonce derivation, so it
  has to exist before the ciphertext does.
- **The relay's name** is the first 16 bytes of the BLAKE3 of the whole
  ciphertext:

  ```
  relay_id = BLAKE3(chunk_ciphertext_0 || … || chunk_ciphertext_{n-1})[..16]
  ```

  The sealing device computes the full hash as it writes the chunks and records
  it as `Attachment.ciphertext_hash`; a reader takes the relay's name from there
  (`Attachment::relay_blob_id`). The relay re-derives it at `finalize` from what
  is on disk (`crates/sunrise-server/src/api/blobs/mod.rs#blob_key`) and returns
  it as `blb_` + 32 lowercase hex. It is the relay's storage key and the
  `{blob_id}` segment of `GET /api/v1/blobs/{blob_id}`.

Both travel in the attachment op, so no mapping table is needed.

## Layout

```
$VAULT/blobs/<blob_id_hex[..2]>/<blob_id_hex>/<chunk_idx>.bin
```

Per `crates/sunrise-private-file/src/blob_store.rs:4,79-86`: the first two hex
characters of the 16-byte `blob_id` are a fanout directory (256 buckets), then a
directory named by the full hex, then one file per chunk index. Each file is one
sealed chunk — opaque ciphertext, no header (see
[`../03-crypto/data-encryption-format.md`](../03-crypto/data-encryption-format.md)
§Blob chunks).

The relay uses the *same* `BlobStore` type and therefore the same layout, rooted
per account (§Server-side storage below).

## Chunking

- Chunk size: **256 KiB (262 144 bytes)**, `CHUNK_PLAINTEXT_LEN`
  (`crates/sunrise-crypto/src/blob_chunk.rs:62#CHUNK_PLAINTEXT_LEN`), per
  [`../03-crypto/data-encryption-format.md`](../03-crypto/data-encryption-format.md).
- An attachment of N bytes produces ⌈N / 256 KiB⌉ chunks.
- Chunks are streamed to/from the server independently.
- **Two different numbers, often confused.** 256 KiB is the *plaintext* chunking
  unit. 1 MiB is the relay's ceiling on a single *ciphertext* chunk body
  (`MAX_CHUNK_BYTES`, `crates/sunrise-server/src/api/blobs/mod.rs#MAX_CHUNK_BYTES`), alongside a
  4096-chunk cap (`crates/sunrise-server/src/api/blobs/mod.rs#MAX_CHUNK_COUNT`) and a 100 MB per-blob cap
  (`crates/sunrise-server/src/api/blobs/mod.rs#MAX_BLOB_BYTES`). A 256 KiB plaintext
  chunk seals to 256 KiB + a 16-byte tag, comfortably inside the ceiling; the
  ceiling is an anti-DoS bound on a request body, not a chunk size.

## No key-sharing dedup

> **A `blob_key` MUST NOT seal two different byte sequences at one chunking.**
> The chunk nonce is derived from `blob_key ‖ chunk_aad` and carries no
> randomness
> ([`../03-crypto/data-encryption-format.md`](../03-crypto/data-encryption-format.md)
> §Blob chunks), so reusing a key across two distinct plaintexts at the same
> `(blob_id, chunk_idx, chunk_count)` reuses an XChaCha20-Poly1305 nonce — which
> forfeits confidentiality of both messages and leaks the Poly1305
> authentication key. Every sealed byte sequence — every attachment, every
> thumbnail, every re-attach of the same file — gets a fresh 32-byte random
> `blob_key`.
>
> The chunking is part of the nonce and not only of the AAD, which is what stops
> a *re*-chunking of one blob under one key from being a second sealing at the
> same nonce. That was a real hole until `CRYPTO_SUITE_V = 3`: the nonce named
> only `chunk_idx`, so re-splitting the same attachment produced two ciphertexts
> over one keystream.

Consequently there is **no dedup by key sharing**, at any scope. Two attachments
of the same file are two blobs with two keys and two `blob_id`s.

What this buys, beyond not being broken: content-addressing over ciphertext never
collides across attachments, which is what makes
[`../01-architecture/trust-and-server-role.md`](../01-architecture/trust-and-server-role.md)`:52`
true — the relay learns "these two uploads are the same ciphertext", never "these
two attachments are the same file".

Dedup that *does* survive is dedup of the identical *ciphertext*: one account's
devices re-uploading the same sealed bytes converge on one stored copy, because
the relay's name is that ciphertext's hash. That is a storage optimisation on the relay,
visible to no one else.

## Server-side storage

The relay stores the same sealed chunks under its own name for the blob, in the same
`BlobStore` layout, rooted **per account**:

```
<blob_root>/committed/<blake3(account_id)[..16] hex>/blobs/<blob_id_hex[..2]>/<blob_id_hex>/<idx>.bin
<blob_root>/committed/<blake3(account_id)[..16] hex>/manifests/<blob_id_hex>
```

The per-account root is deliberate and load-bearing (`crates/sunrise-server/src/api/blobs/mod.rs:31-39`, `crates/sunrise-server/src/api/blobs/mod.rs#account`):
content addressing without it would be a cross-tenant read primitive, since one
account could name another's blob by its hash. A grantee naming an owner's
`blb_…` therefore gets `404 BLOB_NOT_FOUND` — "No committed blob under that id
**for this account**" ([`../06-server/api.md`](../06-server/api.md) §Blobs). This
is one of the reasons cross-user sharing is not built
([ADR-0027](../11-adr/0027-v1-self-host-first.md)).

The manifest (`"<chunk_count> <size_bytes>"`) is written **after** every chunk
(`crates/sunrise-server/src/api/blobs/mod.rs#finalize`), so a crash mid-commit leaves an invisible partial rather
than a short read: a reader that finds no manifest sees no blob.

Upload is three calls, not one: `POST /blobs/init` reserves an `up_…` id and
hands back one URL per chunk, `PUT /blobs/{upload_id}/{idx}` uploads each sealed
chunk, `POST /blobs/finalize` verifies and commits. The per-blob key never goes
near any of them — it rides inside the attachment op envelope.

The client is `sunrise_core::sync_driver`, draining the `blob_uploads` queue
`Core::attach_file` writes. Two consequences of that shape are worth knowing
from this side of the wire. The `up_…` id is reserved **once per blob**, not
once per attempt, and persisted before the first chunk goes out, so a retry
re-`PUT`s into the same pending directory rather than stranding one per
attempt. Attempts are spaced from 5 seconds up to an hour and never stop, since
the uploading device may hold the only copy. And what a reader asks `GET /blobs/{blob_id}` for is derived on the
reading device: the blob's address is the first sixteen bytes of BLAKE3 over its
ciphertext, which the *sealing* device computed while writing the chunks and
recorded on the attachment op, because a device that has only the metadata
cannot hash ciphertext it does not have.
`crates/sunrise-core/src/blob_sync.rs` carries the rest. A failed upload is
abandoned after ten attempts today, which is a defect ([#1461](https://github.com/justin13888/Sunrise/issues/1461)): the bytes
are then on one device only.

## Lazy fetch

A device decides per-attachment when to fetch. Default policies:

| Class | Auto-fetch? |
|---|---|
| Image referenced in a Note currently rendering | Yes |
| Attachment on Today's tasks | Yes |
| Older attachment | On click |
| Mobile on metered network | "On click" only by default (`attachments.auto_fetch_on_cellular`, default off) |

## Cache eviction

A core-owned, per-device least-recently-used cache, as decided in
[ADR-0053](../11-adr/0053-attachment-thumbnails-and-native-rendering.md) §5 and
specified in [`../02-domain/attachments.md`](../02-domain/attachments.md) §Local
cache. The limit is the device-scoped preference `attachments.cache_limit_bytes`
([`../02-domain/preferences.md`](../02-domain/preferences.md)): default **1 GB
on desktop, 200 MB on phone and tablet**, configurable from a minimum of
**100 MB** up to 50 GB. Recency is the last-access time stamped on each preview
or open. Evicted blobs can be re-fetched; eviction does not affect the metadata
or the user's logical "this attachment exists" state. It never evicts a blob
with an upload pending, a thumbnail, or a blob open in a preview.

A chunk's cache row has a `state` field: `absent | downloading | cached | partial | evict_pending`.

- Eviction targets `cached` rows least recently used first; `downloading` rows are never evicted.
- If a `cached` row would be evicted but a fetch references it, eviction is skipped and the row stays.
- A `downloading` row's bytes are kept on disk until either completion (→ `cached`) or cancellation (→ `partial`); a partial row may be GC'd after 7 days unreferenced.

## Server-side chunk GC

The server retains a chunk while:

- Any unrevoked attachment op in any non-compacted Stream references its `blob_id`.
- OR within 30 days of upload (regardless of references).

A cron job runs every 4 hours; chunks not meeting either condition are deleted. Self-hosters can override `[blob] gc_grace_days = 30` and `[blob] gc_interval_hours = 4`.

## Integrity model

There is no `BlobMeta` structure. The metadata a blob has is the `Attachment`
entity itself — `{blob_key, blob_id, chunk_count, content_hash, size_bytes,
mime_type, filename}`, specified at
[`../02-domain/attachments.md`](../02-domain/attachments.md)`:17-33` and modelled
at `crates/sunrise-domain/src/attachment.rs:23#Attachment`.

Integrity comes from three facts, each at a different layer:

1. **`Attachment.content_hash` is the BLAKE3 of the concatenated *plaintext*.**
   The client checks it after reassembly and decrypt. It is the end-to-end
   guarantee, and it is the only hash the relay cannot compute.
2. **`FinalizeRequest.chunk_hashes` are BLAKE3 of each *ciphertext* chunk**, and
   `FinalizeRequest.content_hash` is BLAKE3 of the concatenated ciphertext
   (`crates/sunrise-server/src/api/blobs/mod.rs#FinalizeRequest`). The relay re-hashes what is on disk and refuses on
   mismatch (`crates/sunrise-server/src/api/blobs/mod.rs#finalize`, `sunrise_blob_hash_mismatch_total`), which
   catches a chunk that never arrived, arrived truncated, or arrived corrupted —
   at upload time, rather than months later on another device.
3. **The XChaCha20-Poly1305 tag inside each sealed chunk** catches any
   modification of stored bytes at open time, whoever made it.

Note that `content_hash` means two different digests in the two places it
appears: a **plaintext** digest on the `Attachment` (rule 1) and a **ciphertext**
digest in `FinalizeRequest` (rule 2). They are not interchangeable and neither is
derivable from the other.

## CLI / web limitations

- CLI: `sunrise attachments` lists a task's attachments, and `sunrise attachment`
  adds, removes, fetches and cancels, one file per command.
- Web: attachments do not work yet. The blob store is plain `std::fs`, which the wasm target does not have, so adding one fails with an error ([ADR-0055](../11-adr/0055-web-wasm-core.md)).
