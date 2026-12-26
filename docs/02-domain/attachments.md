---
status: accepted
---

# Attachments

Files attached to Tasks and Notes. The file content lives in the encrypted blob
store; metadata lives in the op log. Thumbnails, native rendering, the local
cache and the cellular gate are decided in
[ADR-0053](../11-adr/0053-attachment-thumbnails-and-native-rendering.md).

## Fields

Shared types are defined in
[`overview.md` §Common CDDL types](./overview.md#common-cddl-types).

What a device writes and signs:

```cddl
Attachment = {
    id:              tstr .regexp "att_[0-9A-HJKMNP-TV-Z]{26}",
    created_at:      timestamp,
    updated_at:      timestamp,
    parent:          entity-ref,        ; Task today; Task or Note per §Parents
    filename:        text<256>,
    mime_type:       text<128>,
    size_bytes:      uint,              ; 1 .. 100_000_000; see §Size policy
    blob_key:        bstr .size 32,     ; per-blob symmetric key; sealed inside the op envelope
    blob_id:         bstr .size 16,     ; assigned by the creating device
    chunk_count:     uint,              ; >= 1
    content_hash:    bstr .size 32,     ; BLAKE3 of plaintext; end-to-end integrity
    ciphertext_hash: bstr .size 32,     ; BLAKE3 of the ciphertext; the relay's name for the blob
    ? thumbnail-fields,                 ; see §Thumbnail and dimensions
    deleted:         bool,
    unknown-fields,                     ; see overview.md
}
```

### Thumbnail and dimensions

Additive fields, registered through the entity registry, gated by the feature
id `attachment.thumbnail` in `vault_requires`, and preserved by an older build
([ADR-0045](../11-adr/0045-schema-identity-and-feature-gating.md),
[ADR-0053](../11-adr/0053-attachment-thumbnails-and-native-rendering.md),
`DOC_SCHEMA_V` 13). They are fields of
`crates/sunrise-domain/src/attachment.rs:23#Attachment`:

```cddl
; All optional; all written with the attachment and never changed. A key
; that is unset is absent from the map, so an attachment without a
; thumbnail encodes exactly as it did before these fields existed.
thumbnail-fields = (
    ? width:                     uint,           ; original, px, when the source knows it
    ? height:                    uint,
    ? thumbnail_blob_id:         bstr .size 16,
    ? thumbnail_blob_key:        bstr .size 32,  ; fresh key; never the original's
    ? thumbnail_mime:            "image/jpeg" / "image/png",
    ? thumbnail_size_bytes:      uint,           ; 1 .. 262_144 (one chunk)
    ? thumbnail_content_hash:    bstr .size 32,  ; BLAKE3 of the thumbnail plaintext
    ? thumbnail_ciphertext_hash: bstr .size 32,  ; BLAKE3 of the sealed chunk; the relay's name for it
)
```

The six `thumbnail_*` fields are present together or not at all, and a reader
uses a thumbnail only when all six are there, `thumbnail_mime` is JPEG or PNG,
the size is one chunk and the ciphertext hash is not zero
(`Attachment::thumbnail`). Anything else is ignored rather than rendered.
`thumbnail_ciphertext_hash` is there for the reason `ciphertext_hash` is: the
relay names a committed blob by its ciphertext hash, and a device holding the
op and not the bytes cannot compute it, so without it a receiver would hold
the thumbnail's key and have no way to ask for it.

A thumbnail is always one chunk, so it has no `chunk_count`. The blob reference
is flattened into fields rather than nested, so the op-envelope shape has no
sub-record to version separately. The digests are BLAKE3, matching the hash
used everywhere else, including the relay's finalize check
([`../06-server/api.md`](../06-server/api.md) §Blobs).

The vault requires the feature the first time an attachment carries the
fields. While another paired, unrevoked device has not advertised
`attachment.thumbnail`, the attachment is written without them instead of
being refused, and its thumbnail chunks are discarded: the file is what the
user asked to attach, and an older device must not be locked out of writing
attachments by one it never asked for (`core.attachment.thumbnail_dropped`).
Once the vault requires the feature, a build without it reads attachments and
refuses to write them ([ADR-0045](../11-adr/0045-schema-identity-and-feature-gating.md)
§8).

On disk the fields are eight nullable `attachments` columns (migration 0038).
A row a build without those columns projected from an op that carried them
holds them in `extra`; the engine reads them from there when the column is
NULL and drops them from the row's unknown fields, so they are neither lost by
the upgrade nor written twice.

## Parents

An attachment's `parent` is a **Task** or a **Note**.

- **Task** is accepted today. `AttachmentDraft::validate` rejects every other
  kind (the `attachment.parent` constraint).
- **Note** is accepted once the `Note` entity has a command path
  ([`notes.md`](./notes.md)): a note is where a document about a Stream or a
  Block belongs, so attaching to a note covers them without a parent kind per
  entity. Until then, validation keeps refusing it.
- **Streams, Blocks and Routines are not parents.** A routine's attachment would
  repeat on every occurrence; a stream or block attachment is a note with one
  attachment.

## Write-once metadata

An Attachment is created and thereafter only tombstoned. Every field but
`deleted` describes one specific run of ciphertext identified by
`content_hash`, so changing one would be describing different bytes: there is
no update op and no patch type. Re-attaching an edited file is a new
attachment, which is what content addressing already implies. The same holds
for the thumbnail: it is written with the attachment or never, and a later
device does not add one.

The two commands are `AttachFile` and `DetachFile`; the read is
`Query::TaskAttachments`.

`blob_key` is generated **client-side, before upload** — the file has to be
sealed under it to be uploadable at all, so the core cannot mint it after the
fact. It is the one secret the metadata carries, and losing it orphans the
blob on every other device, so it rides in the op envelope like the rest of
the entity.

## Storage

- **Plaintext** is never on the wire and never stored unencrypted at rest.
- Each attachment has a per-blob symmetric key, generated client-side.
- Plaintext is encrypted with that key (AEAD; chunked so streaming partial reads work).
- The key is carried on the Attachment itself (`blob_key`) alongside the blob id and chunk count, sealed inside the op envelope.
- The encrypted blob is uploaded to the server. There is no LAN-local option: [`../01-architecture/deployment-topologies.md`](../01-architecture/deployment-topologies.md) defines two topologies, neither of which is LAN-only.

## Size policy

- Hard limit per attachment: **100 MB, fixed** (`MAX_BLOB_BYTES`, `crates/sunrise-server/src/api/blobs/mod.rs#MAX_BLOB_BYTES`). It is a compile-time constant, not an operator setting and not a plan tier. The constant's own doc comment still describes it as "100 MB on managed cloud, configurable on self-host", which [ADR-0027](../11-adr/0027-v1-self-host-first.md) retires; correcting that comment is a code change.
- Recommended UX: nudge the user toward external storage links (Drive, Dropbox) for files > 25 MB.
- No per-vault quota. The only ceiling is the fixed 100 MB per attachment above; there is no per-account accounting to charge a vault total against ([ADR-0027](../11-adr/0027-v1-self-host-first.md)).

## Image previews (thumbnails)

The **source device** makes the thumbnail at attach time, with its platform's
own APIs (ImageIO and QuickLook Thumbnailing on Apple), for whatever the
platform can thumbnail: images, the first page of a PDF, a video's poster frame,
documents where the OS offers one.

- **Format:** JPEG (quality 0.8) when the source has no alpha, PNG when it has.
  Never AVIF, HEIC or WebP, because the receiver must decode it and every
  platform decodes JPEG and PNG natively.
- **Size:** longest edge at most 512 px, never upscaled, orientation applied,
  sRGB.
- **No metadata:** EXIF, GPS and XMP are stripped, so a thumbnail never leaks a
  photo's location to a device that did not fetch the photo.
- **One chunk:** at most 256 KiB. Over the limit, a JPEG is re-encoded at 0.6
  then 0.4, a PNG is downscaled to 384 px then 256 px, and if it still does not
  fit the attachment has no thumbnail.
- **Its own blob, with its own fresh random `blob_key` and `blob_id`.** It MUST
  NOT reuse the original's key: the chunk nonce is derived from
  `blob_key ‖ u32_be(chunk_idx)` and carries no randomness, so one key over two
  different plaintexts is a nonce reuse
  ([`../03-crypto/data-encryption-format.md`](../03-crypto/data-encryption-format.md)
  §Blob chunks).
- **Always auto-fetched**, whatever the size threshold, except on a network the
  OS marks constrained.

Generating thumbnails on receivers is rejected: every receiver would have to
fetch the full ciphertext just to make one, defeating lazy fetch.

**What is built.** The Apple pane renders the thumbnail when a file is
attached (`apps/apple/Sunrise/Tasks/ThumbnailRenderer.swift`), with QuickLook
Thumbnailing for the image and ImageIO for the original's pixel size and the
encoding. It redraws into a fresh sRGB bitmap, so none of the original's
metadata survives; ImageIO's JPEG encoder adds three Exif tags of its own
about the thumbnail (sRGB and its pixel size). `Core::attach_from` checks
the type, the leading bytes and the size again, seals the thumbnail as a
one-chunk blob under a fresh key and id, and queues it for upload beside the
original. A receiver's sync driver fetches it unasked, before any original,
and `Core::thumbnail_bytes` hands it to the client verified.

## Rendering

Clients render only what their platform decodes natively, and hand everything
else to the system.

| Platform | Inline preview | Otherwise |
|---|---|---|
| macOS | `Image` (ImageIO), PDFKit, and `QLPreviewView` for every type QuickLook supports | **Open in…** (`NSWorkspace` open-with) |
| iOS / iPadOS | `Image`, PDFKit, `QLPreviewController` | **Open in…** (share sheet) |
| Android | `ImageDecoder`, `PdfRenderer` | **Open in…** (`ACTION_VIEW` chooser) |
| Windows, Linux | the platform image and PDF viewers' components | **Open in…** (system default handler) |

Clients never bundle a third-party decoder. Decrypted plaintext handed to a
previewer or to "Open in…" goes to a per-launch temporary directory, is deleted
when the preview closes and at the next launch, and is not counted as cache.

**What is built** on Apple (`apps/apple/Sunrise/Views/AttachmentsView.swift`).
An image is drawn inline with `Image`; every other type goes to QuickLook,
`QLPreviewView` on macOS and `QLPreviewController` on iOS, which covers PDFs.
iOS asks `QLPreviewController.canPreview`; macOS has no such question, so it
previews the content types QuickLook ships generators for (PDF, text, images,
audio and video, presentations, spreadsheets, RTF, HTML, 3D) and gives every
other type **Open in…**, the system's open-with, rather than a generic icon.
Plaintext lives under `sunrise-previews/<launch>` in the temporary directory
(`PreviewFiles`), and the previewed attachment is pinned in the core's cache
until the preview closes. A row shows its thumbnail once it has arrived.

## Lazy fetch

Attachments are not pre-fetched on sync. Each device pulls on first view,
verifies and keeps the sealed chunks in its local blob store.

- **Auto-fetch threshold: 10 MiB** (`crates/sunrise-core/src/blob_sync.rs#AUTO_FETCH_MAX_BYTES`).
  Smaller attachments fetch without asking on first view.
- Larger attachments show an inline placeholder with file name, size and a
  **Download** button. **Cancel** during transfer stops it and marks the
  request `partial: true`.
- A transfer that stops for any reason (cancelled, a dropped link, the app
  quitting) keeps the chunks it has, and the next attempt goes on from there.
  Chunks are 256 KiB each
  ([`../03-crypto/data-encryption-format.md`](../03-crypto/data-encryption-format.md)
  §Blob chunks), so an interruption costs at most one.
- **Cellular:** the client reports the network class (`unmetered`, `cellular`,
  `constrained`) and the Rust fetch drain decides. The device-local preference
  `attachments.auto_fetch_on_cellular` (default **off**) gates unasked fetches on
  cellular. An explicit Download always proceeds; over the threshold on
  cellular, it first confirms the size.

  **Built.** `Core::set_network_class` records what the client reports, and
  `Unmetered` until it does, so a client that never reports keeps the
  behaviour from before the gate. The drain's queue is `auto_fetch_policy`
  (`crates/sunrise-core/src/blob_cache.rs`) applied to it:

  | Network | Thumbnails | Originals under the threshold |
  |---|---|---|
  | `unmetered` | fetched | fetched |
  | `cellular` | fetched | fetched only when `attachments.auto_fetch_on_cellular` is on |
  | `constrained` | waits | waits |

  A requested fetch (`Core::fetch_attachment`) ignores the table. The Apple
  app reports the class from `NWPathMonitor` (`isConstrained`, then
  `isExpensive`) to every bridge as `CoreBridge` makes it, before any sync,
  including a background one with no window, can drain; and its Download asks first, naming the size, when the
  attachment is over the threshold and the path is cellular.

### The byte path

One pipeline moves every attachment, a chunk at a time, in both directions and
at both ends. No device and no relay holds more than a chunk of a file in
memory for it (`crates/sunrise-e2e/tests/attachment_memory.rs`).

| Step | What happens | If it is interrupted |
|---|---|---|
| **Attach** | `Core::attach_from` reads the file, seals each chunk into the local blob store, then writes the attachment and its `blob_uploads` row in one transaction | nothing is attached, and the chunks written so far are deleted then or at the next launch |
| **Upload** | the sync driver drains `blob_uploads` over the relay's `init`, `PUT` and `finalize` | the next attempt asks the relay which chunks it has and sends the others |
| **Download** | each chunk is fetched, opened under its AEAD tag and stored | the next attempt fetches the chunks that are missing |
| **Read** | `Core::write_attachment_to` opens the chunks one by one and checks `content_hash` at the end | |

A download stores the last chunk only after the whole file matched
`content_hash`, so a blob with every chunk in the store is the file its author
sealed.

**Ordinary sync does not wait for a file.** Transfers run beside the session on
connections of their own, one for each direction, so ops keep flowing while
100 MB does (`crates/sunrise-core/src/blob_sync.rs`).

**A failed upload is never given up**, because this device may hold the only
copy. Attempts are spaced up to an hour apart, and an attempt that moved any
chunk starts again at the shortest wait. A relay that limits how many bytes an
account may send therefore slows a file and never stops it, even when the limit
is far below the file's size. The row says which it was
(`Core::attachment_upload_hold`): the relay is limiting uploads, or it refused
the file.

**Progress** is `Core::attachment_transfers`: every running transfer with the
bytes that have arrived, those of an earlier attempt included. The change feed
names the attachment when a transfer starts and when it ends. The Apple pane
draws a bar in the row, and the CLI a line on stderr.

The 10 MiB threshold bounds only what is fetched *unasked*
([#227](https://github.com/justin13888/Sunrise/issues/227)).
`Core::fetch_attachment` (`crates/sunrise-core/src/blob_fetch.rs#fetch_attachment`)
asks for one named attachment whatever its size: it writes a `blob_fetches`
row, the sync driver drains it with no size predicate, and the call returns
when the chunks are here. `Core::cancel_attachment_fetch`
(`crates/sunrise-core/src/blob_fetch.rs#cancel_attachment_fetch`) is the
Cancel button, and it marks the request `partial` without needing the relay to
agree, because a stalled transfer is what people cancel. Both are behind the
pane's Download and Cancel controls and behind `sunrise attachment get` /
`cancel`.

**A new device gets every thumbnail.** What to fetch is a query over every live
attachment whose bytes are not here, thumbnails first, and not a scan of the
newest rows, so a vault of any size finishes.

`partial: true` lives on the local request row rather than on the attachment,
because it is a fact about this device's cache, and the attachment row is a
replicated write-once entity.

Thumbnails, QuickLook, the cache below and the cellular gate are built
([#346](https://github.com/justin13888/Sunrise/issues/346)). The end-to-end proof
that a second device shows a thumbnail without fetching the original is
`crates/sunrise-e2e/tests/attachment_thumbnail.rs`.

## Local cache

The Rust core owns a least-recently-used cache over the sealed chunks in the
local blob store. It is device-local: nothing about it syncs.

- **Size:** default **1 GB** on desktop and **200 MB** on phone and tablet
  (the client passes its device class), configurable per device from 100 MB to
  50 GB (`attachments.cache_limit_bytes`, device-local).
- **Recency:** each preview or open stamps a last-access time in a local table.
- **Eviction** runs after each fetch and at launch, least recently used first,
  until usage is under the limit. It never evicts:
  - a blob with an upload pending or unfinished (this device may be its only
    holder);
  - a thumbnail;
  - a blob open in a preview right now.
- **A re-fetch after eviction** is the ordinary lazy-fetch path.
- **Settings → Storage** shows usage, the limit, **Clear cache** (evicts every
  evictable blob) and the cellular toggle.

**Built** (`crates/sunrise-core/src/blob_cache.rs`). The index is the
device-local `blob_cache` table (migration 0038): one row per blob in the local
blob store, with its sealed size, its last-open time, whether it is a
thumbnail, and when it was evicted. Specifically:

- **What counts** is sealed bytes, the plaintext plus one 16-byte tag per
  chunk, of every indexed blob not evicted, thumbnails and pending uploads
  included. `Core::attachment_cache_usage` reports it with the limit and the
  evictable part.
- **A download that is not finished** is indexed too (`complete = 0`), so its
  chunks count against the limit and **Clear cache** deletes them.
- **Recency** is stamped by `Core::attachment_bytes` and
  `Core::write_attachment_to`, which every preview and open reads through, and
  by every store.
- **Eviction** runs after each attach and each fetch, under the same hold of
  the database lock that indexed the new blob, so fetches finishing together
  cannot leave the cache over its limit. That pass spares the blob it just
  indexed, so a file larger than the whole limit is still there when its
  Download returns, and goes on the next pass. Eviction also runs at launch, in
  `Core::open`. The first launch of a vault after migration 0038 first indexes
  any blob on disk the index does not know, as opened at time zero, and records
  in `blob_cache_backfill` that it has; later launches skip that pass, because
  every attach and fetch indexes what it stores. A failure at launch is logged
  as `core.attachment.cache_enforce_failed` and the vault opens. "An upload
  pending or unfinished" is any `blob_uploads` row, however often it has
  failed, since its blob may exist nowhere else. "Open in a preview" is
  `Core::pin_attachment`, counted and keyed by the attachment, released by
  `Core::unpin_attachment`, which reads no row, so a preview closed by a delete
  still releases it.
- **The limit** is `attachments.cache_limit_bytes` as resolved. When the
  vault's preferences cannot be read, it is the key's default for the class of
  the platform the build runs on, the value a device with no `devices` row
  resolves to.
- **An evicted blob stays evicted** until somebody asks for it: the automatic
  fetch drain skips an original whose row records an eviction, because
  fetching it back unasked would hold the cache at its limit by churning it.
  `Core::fetch_attachment` brings it back and clears the mark.
- **The limit** is `attachments.cache_limit_bytes`, resolved with the device's
  class; a limit lowered in Settings is enforced at once
  (`Core::enforce_attachment_cache`). **Clear cache** is
  `Core::clear_attachment_cache`.
- Evictions log `core.attachment.cache_evicted`.

## Client limitations

- `sunrise-cli` lists attachments (`sunrise attachments <task-id>`), adds and
  removes them (`sunrise attachment add <task-id> <path>`, `sunrise attachment
  remove <id>`) and downloads them (`sunrise attachment get <id> [path]`,
  `sunrise attachment cancel <id>`), one file per command. `attachment` starts a
  sync driver, since a download with no driver is a request nothing can service.
  Adding works offline: the next sync uploads the file. `sunrise sync --once`
  waits up to five minutes for attachments on their way, and says so when some
  are left for the next run.
- The attachments *pane* is Apple-only today, and it is *shared* rather than
  macOS-only: `apps/apple/Sunrise/Views/AttachmentsView.swift` and
  `apps/apple/Sunrise/Tasks/AttachmentsModel.swift` compile into both targets
  and are reached from the task editor on each
  (`apps/apple/Sunrise/Views/TaskEditorView.swift:93`).
- Web in private-browsing mode cannot persist large attachment caches; it falls
  back to a per-session memory cache.

## Deletion

`Command::DetachFile` removes an attachment, and deleting its task removes it
with the task. Either way the file is **erased 30 days later**, here and on the
relay.

| When | On this device | On the relay |
|---|---|---|
| At once | A queued upload is withheld, and a running one stops at its next chunk | Nothing |
| 30 days after this device first saw the removal | The sealed chunks, and every row about them, are deleted | `DELETE /api/v1/blobs/<blob_id>`, naming the op that removed it by its stream, device and `seq` |
| After the relay's grace period, once every active device has acknowledged that op | | The ciphertext is reclaimed ([`../06-server/api.md`](../06-server/api.md) §Blobs) |

(`crates/sunrise-core/src/blob_removal.rs`.) The thumbnail goes with the
original.

**A file is removed when nothing live names its blob.** That is a query, not an
event: two attachments of one blob keep it until both are gone, and it does not
matter which device deleted what or in which order the ops arrived.

**Taking it back.** Restoring the task, or redoing the attach, within the 30
days finds the bytes where they were. After a restore the device also asks the
relay to lift a tombstone another device may have placed (`POST
/api/v1/blobs/<blob_id>/restore`). If the relay no longer has the file, a device
that still holds the chunks uploads them again. If no copy is left, opening it
says it was erased (`AttachError::Erased`) rather than offering to try again.

**A device that was away** starts its own 30 days when it learns of the removal,
so it neither brings the file back nor loses it unseen.

**Nothing is erased by a device that may be behind**, because the restore could
be the next op to arrive. A device erases only while its session is live. The
exception is a vault no other device has joined, which erases at launch and may
never have a session.

The relay's grace period, `[storage] gc_grace_days`, is counted from the
`DELETE` and is 30 days by default. So ciphertext can stay on a relay for about
60 days after the user removed the file.

### What the relay waits for

The relay collects a tombstoned blob when:

1. All active devices have acknowledged the removing op, AND
2. The grace period has elapsed.

Acknowledgement is **explicit** via a `device_op_cursor` op emitted by each device every 24 hours and on shutdown. The op carries `(device_id, max_op_seq_observed_per_stream)`. A blob is GC-eligible when:

```
all_active_devices.every(d => d.cursor[stream_id] >= tombstone_op.seq)
  AND now - tombstone.created_at >= gc_grace_days
```

`active_device` = a device that has emitted a cursor op in the last 30 days. A device silent for > 30 days is considered abandoned and excluded from the quorum; re-pairing or re-syncing produces a fresh cursor that takes effect immediately.

The server runs the GC; only the **blobs** are GC'd, never the metadata, since metadata reveals nothing without the wrapped key.

**What the relay can read of this.** A `device_op_cursor` op is sealed, so the
relay cannot read it. The quorum is computed from the cursors each device
declares in cleartext on `POST /sync/subscribe` instead: per stream and
originating device, the highest `seq` it has applied. That is the same
statement. For the relay, a device is active when it is unrevoked and has
declared a cursor within 30 days. The device that sent the `DELETE` is excused,
because it wrote the tombstone op. The grace period is `[storage] gc_grace_days`,
default 30.
