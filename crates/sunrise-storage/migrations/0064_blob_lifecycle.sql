-- 0064: the life of an attachment's bytes on this device, from the first
-- chunk sealed to the last copy erased (issue #1490,
-- docs/02-domain/attachments.md).
--
-- Why
-- ---
--
-- Bytes and the rows about them were written apart. An attach that failed, or
-- a process that died during one, left chunks nothing named. A download kept
-- nothing until all of it had arrived. A removed file was never erased, here
-- or on the relay.
--
-- What this adds
-- --------------
--
-- `blob_staging`: a blob being sealed. The row is written before the first
-- chunk and leaves in the transaction that writes the attachment, so a row
-- found at launch is an attach that never happened, and its chunks go.
--
-- `blob_removals`: a blob no live attachment names any more, since when this
-- device has known it, and the op that removed it, which is what the relay
-- waits for every device to acknowledge. `relay_deleted_at_ms` and
-- `erased_at_ms` say which copies have been let go. `lost_at_ms` marks a file
-- that came back after both were.
--
-- `blob_cache.complete`: 0 while a download holds only some of the chunks, so
-- the cache's limit and Clear cache cover those too. Every row before this
-- was written once all of them were there.
--
-- `blob_uploads.last_error`: the code the last attempt ended with, which is
-- what a client shows as the reason a file has not left this device.
--
-- The two indexes answer "does anything still name this blob".
--
-- Both new tables start empty and are local to this device. No row is
-- rewritten and no projection moves.

CREATE TABLE blob_staging (
    blob_id        BLOB PRIMARY KEY,
    created_at_ms  INTEGER NOT NULL
) WITHOUT ROWID;

CREATE TABLE blob_removals (
    blob_id              BLOB PRIMARY KEY,
    attachment_id        BLOB NOT NULL,
    relay_id             BLOB,
    stream_id            BLOB,
    device_id            BLOB,
    seq                  INTEGER,
    removed_at_ms        INTEGER NOT NULL,
    relay_deleted_at_ms  INTEGER,
    erased_at_ms         INTEGER,
    lost_at_ms           INTEGER
) WITHOUT ROWID;

ALTER TABLE blob_cache ADD COLUMN complete INTEGER NOT NULL DEFAULT 1;
ALTER TABLE blob_uploads ADD COLUMN last_error TEXT;

CREATE INDEX attachments_by_blob ON attachments (blob_id);
CREATE INDEX attachments_by_thumbnail_blob ON attachments (thumbnail_blob_id)
    WHERE thumbnail_blob_id IS NOT NULL;
