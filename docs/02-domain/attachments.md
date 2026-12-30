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

## Ways in

| Client | How a file gets onto a task |
|---|---|
| macOS | **Attach…** (several at once), a drop of several files, **Paste** and ⌘V |
| iOS / iPadOS | **Attach…**: photos, or files, several at once; a drop on iPad; an image shared from another app ([`../07-clients/mobile-ios.md`](../07-clients/mobile-ios.md)) |
| CLI | `sunrise attachment add <task-id> <path>` |

The camera and the document scanner are
[#1596](https://github.com/justin13888/Sunrise/issues/1596). Every one of them
ends in [the byte path](#the-byte-path) below, so the size limit, the thumbnail
and the upload are the same for all.

**Nothing is changed or left out silently.** The bytes attached are the ones
handed over. A pasted image keeps the format it was copied in (the compressed
one where the clipboard also offers TIFF), and a photo keeps its HEIC encoding
and its metadata. That includes where it was taken, unless the user turned that
off in the picker's own Options; the pane on iPhone and iPad says both. Of a
Live Photo only the still picture can be attached, and the pane says so.

**Names.** A file keeps its own. A pasted image takes the name it was copied
with, or `Pasted image 2026-12-27 14.03.05.png`. A photo keeps the library's
name, such as `IMG_0042.HEIC`, or is `Photo 2026-12-27 14.03.05.heic` where the
system hands it over without one. The MIME type is the platform's answer for the
file.

**Several at once** are attached one after another, each whole or not at all. One
that fails stops none of the others. The pane then names each file that was not
added, with the reason, and the ones that were. The message stays until it is
dismissed or more files are added to the task. Files go on being added after the
task's editor is closed, and a failure then is told at the top of the app, under
the task's title.

**Paste** attaches the copied files, or the copied image when there is no file.
⌘V does so while the Attachments pane has the focus. A text field that has the
focus keeps every paste: text goes in as text, and an image does nothing there.
It is not attached instead, because the field may be another screen's, such as
the capture bar.

**The marker.** A task with files has a paperclip on its row, which a screen
reader reads as "2 attachments", and the CLI ends its row with
`(2 attachments)`. `Query::AttachmentCounts` answers for every task in one read,
so a list costs the same however long it is. A removed attachment is not counted.
A cancelled task (`sunrise drop`) keeps its files and its marker. A deleted one
(`sunrise delete`) is on no list while its files' 30 days run, and has its marker
again when it is restored.

## Write-once metadata

An Attachment is created and thereafter only tombstoned. Every field but
`deleted` describes one specific run of ciphertext identified by
`content_hash`, so changing one would be describing different bytes: there is
no update op and no patch type. Re-attaching an edited file is a new
attachment, which is what content addressing already implies. The same holds
for the thumbnail: it is written with the attachment or never, and a later
device does not add one.

The two commands are `AttachFile` and `DetachFile`; the reads are
`Query::TaskAttachments` and `Query::AttachmentCounts`.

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

**A file the relay lost is uploaded again** by a device that has it whole, as after
the relay was put back from a backup (`crates/sunrise-core/src/blob_reupload.rs`,
[ADR-0086](../11-adr/0086-a-device-gives-a-relay-back-what-it-lost.md) §7). The device
asks the relay which files it lacks once after it starts, once a day, and when the
relay's log turns out to be behind. The device that attached the file goes first and
the others a while later, so that they do not all send it. A device without the file
learns of it only when somebody opens it there: the download ends with
`AttachError::AbsentOnRelay`, which the clients put as the server not having the file
and a device that has it bringing it back.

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
with the task. Either way the file is **erased about 30 days later**, from the
relay and from every device that is online.

| When | On the relay | On each device |
|---|---|---|
| At once | `DELETE /api/v1/blobs/<blob_id>` marks the blob, naming the op that removed it, and the 30 days run | A queued upload is withheld, and a running one stops at its next chunk |
| 30 days after the deletion | The same request, sent again, confirms the removal once every device in use has said, since the 30 days ended, that it told of all it restored | The sealed chunks, and every row about them, are deleted once the relay answers that it still has the file, or has let it go |
| An hour after that, at the next maintenance pass | The ciphertext is deleted | |

(`crates/sunrise-core/src/blob_removal.rs`; the relay's side is
[`../06-server/api.md`](../06-server/api.md) §Blobs.) The thumbnail goes with the
original. The relay's wait is the same 30 days and not a second 30.

**The 30 days belong to the deletion.** They run from the op that won the
`deleted` register. A file deleted, restored and deleted again has 30 new days,
whether or not a device looked in between.

**A file is removed when nothing live names its blob.** That is a query, not an
event: two attachments of one blob keep it until both are gone, and it does not
matter which device deleted what or in which order the ops arrived.

**Taking it back.** Restoring the task, or redoing the attach, within the 30
days finds the bytes where they were. Every device that sees the restore asks
the relay once to call the removal off (`POST
/api/v1/blobs/<blob_id>/restore`), so it does not matter which device made it,
or whether any had acted on the removal. If the relay no longer has the file, a
device that still holds the chunks uploads them again. Only if no copy is left
does opening it say that it was erased (`AttachError::Erased`).

**Two clocks have to agree.** The relay counts by its own clock from the first
request, and a device sends the second only once the 30 days are over by its
clock as well. So one clock that is wrong or ahead erases nothing early.

**A deletion made offline** reaches the relay late, so the request also says how
long the file has been gone. A device vouches only for time it has witnessed: at
most one day for each time it looked, less one day for a clock that may have
jumped. A device in daily use loses two days that way. A clock that goes back
takes off again what it can have added while it was ahead, so a clock that is
wrong at every start and put right after each adds nothing.

**Nothing is erased by a device that may be behind**, because the restore could
be the next op to arrive. A device erases only while its session is live, and
checks again, in the transaction that erases, that the file is still removed. It
asks for nothing while it knows of an op it has not applied: one held back for a
key, one a newer version wrote, or one the relay could not supply. The same goes
for a stream in which one device wrote two histories (a fork) of which this
device has only one: the other can hold the restore (§When it takes longer than
30 days).
The exception is a vault no other device has joined and that has nothing on a
relay to wait for: it erases at launch, after 31 days it has witnessed.

### What the relay waits for

The relay deletes a removed blob when all of these hold:

1. `[storage] gc_grace_days` have passed since the deletion. The default is 30,
   and a lower value counts as 30.
2. A device then asked again, saying that the 30 days are over by its clock too.
3. Every other device in use has said, since the 30 days ended, that the relay
   knows of everything it restored, and has applied the op that removed the file.
4. An hour has passed since then with no restore.

A device in use is one that is not revoked and was heard from in the last 60
days. That is twice the 30 so that a device which went offline on the day of the
deletion, and restored the file while it was away, is waited for. The relay
reads this from the cursors each device declares in cleartext on `POST
/sync/subscribe`: per stream and originating device, the highest `seq` it has
applied. It never reads a `device_op_cursor` op, which is sealed. The device that
sends the request is excused, because it speaks for itself.

**Being connected is not enough.** A device that restored a file while it was
away connects first and sends the restore afterwards, and the session can end in
between. So what counts is a request of its own (`POST /api/v1/blobs/told`),
which a device sends only when no op waits in its outbox and the relay has
answered for every blob it brought back. It asks the relay for the time, then
looks, then names that time, so a restore made in the meantime is not covered.
A device that is cut off before that, at whatever point, or that is too old to
know the request, has said nothing. That keeps files longer and can lose none.

**A restore outlasts the deletion it undid.** The relay notes when a blob was
restored, and no removal is counted from before that. A device that has not heard
of the restore yet may still ask for the old deletion, whose 30 days are over;
they start again, and are called off once it hears.

Only the **blobs** are deleted, never the metadata, which reveals nothing without
the wrapped key.

### When it takes longer than 30 days

Each of these keeps a file longer, because the alternative could lose one that
somebody restored:

- **A device in use is away.** The relay keeps the file until that device is
  back, is revoked, or has been silent for 60 days. Revoking a lost device ends
  the wait at once.
- **The relay cannot tell devices apart**, because it runs with
  `require_device_sig` off. It then waits for 60 days in all.
- **The deletion was made offline on a device that is seldom opened.** Time that
  device did not witness is not counted.
- **The file is from before the relay knew it by a name**, so nobody can be
  asked. A device in a live session erases its own copy after 61 days it has
  witnessed.
- **A device still runs `core-v0.2.0`.** That version has no code that erases a
  file. It keeps its own copy of every removed file until it is updated, and
  while it is in use the relay keeps them too, because it never says that it told
  of its restores. Update or revoke it.
- **A device was restored from an old copy by a version before
  [ADR-0079](../11-adr/0079-a-restore-never-reuses-a-sequence-number.md)**, so
  that it wrote two histories. A device that knows of the fork and has not joined
  the other side erases nothing in that stream, and asks the relay for nothing.
  Reading a snapshot record of the other side joins it
  ([`../04-storage/compaction.md`](../04-storage/compaction.md)), and the wait is
  over once everything that other side is known to have written is in. Only a
  record whose frontier states the other history counts. The same edits can also
  come in a record that states this device's own history, written by a device that
  had joined the other, or one that states a longer history than this device
  holds. Such a record does not say that both sides are in it, so the device keeps
  the files, for good if no other record comes. It also keeps them if no device
  has the other side any more.
- **The relay's operator keeps copies.** A backup of the relay, or a versioned
  bucket under an object store, still holds the ciphertext of an erased file
  until that copy is rotated out. The relay cannot reach those copies. They stay
  sealed: the key is on the devices.
- **The relay is older than this scheme.** It refuses the request, and it and the
  devices keep everything. Update the relay before the apps. The apps and
  `sunrise sync status` say so where they show other sync problems.

A device silent for more than 60 days that comes back with a restore uploads the
file again if it, or any other device, still holds it. If none does, the file is
reported as erased.

### Files in a stream shared with you

A viewer's device keeps its own copy of the files in a shared stream. It erases
its copy 30 days after the owner removed the file, as the viewer's replica of the
stream has it, and it asks nobody
(`crates/sunrise-core/src/core/shared_replica/erasure.rs`). Restored before that,
the copy stays. Restored later, it is downloaded again if the owner's relay still
has the file. A device erases nothing in a stream it may be behind on. An op of
the owner's that never came counts for that as long as it may be missing, since
it may be the restore: where the owner's device is gone, for good, and the
removed files stay for as long as the share is read. Places the owner's device
only skipped
([ADR-0086](../11-adr/0086-a-device-gives-a-relay-back-what-it-lost.md) §9) keep
nothing. A device erases nothing either where a device of the owner's wrote two
histories, as far as the replica knows: it has no way to join the one it does not hold, so it
keeps the removed files for as long as it reads the share. A share that expired
or was ended brings no more ops, so what had been removed by then is erased, with
a fork or without.

This happens on the viewer's device when it is next online, so an owner cannot
count on it: whoever could read a file could also have saved it elsewhere.

### What people are told

The attachments of a task and Settings › Storage say it in the Apple apps, and
the CLI says it after `sunrise attachment remove` and after `sunrise delete` of a
task with files: the file is erased for good 30 days after deletion, later while
a device is away, and restoring brings it back until it is erased. They also say
where that wait ends: a device not heard from for 60 days is no longer waited
for, so a restore it made while it was away can come too late.

### What a pass costs

Every frame that arrives and every edit wakes the driver, so a pass must cost
nothing when there is nothing to do. The transaction that applies an op which
can remove a file or bring one back also names its blobs in `blob_checks`, and a
pass looks only at those. With none there and nothing due yet, it runs one
statement, whatever the size of the vault. With work to do it holds the database
for at most 64 blobs at a time
(`crates/sunrise-core/src/blob_removal/look.rs`).
