-- 0066: the life of an attachment's bytes on this device, from the first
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
-- `blob_removals`: a blob no live attachment names any more, with the op that
-- removed it (`stream_id`, `device_id`, `seq`) and that op's own time
-- (`removed_at_ms`). Another op is another removal, and starts the row again.
-- `kept_ms` is how long this device has witnessed the blob to be removed, up to
-- `looked_at_ms`. The relay was last asked to let it go at `asked_at_ms` and is
-- asked again `ask_after_ms` later; `collected` and `erased_at_ms` say which
-- copies are gone, its and this device's. `lost_at_ms` marks a file that came
-- back after every copy was.
--
-- `blob_returns`: a live blob an op brought back, with that op, and whether the
-- relay has answered for it (`settled`). One device's restore can reach another
-- that never saw the removal and holds the only copy left, so this is kept
-- apart from the removals.
--
-- `asked_at_ms` is NULL until the relay was asked once.
--
-- `blob_checks`: the blobs an op may have removed or brought back since this
-- device last looked. The transaction that folds the op writes them, so what
-- changed is known without reading every attachment, and they leave in the one
-- that records what became of them.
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
-- The new tables are local to this device. All start empty but `blob_checks`,
-- which starts with every blob there is, so that what was removed before this
-- is found. No row is rewritten and no projection moves.

CREATE TABLE blob_staging (
    blob_id        BLOB PRIMARY KEY,
    created_at_ms  INTEGER NOT NULL
) WITHOUT ROWID;

CREATE TABLE blob_removals (
    blob_id        BLOB PRIMARY KEY,
    attachment_id  BLOB NOT NULL,
    relay_id       BLOB,
    stream_id      BLOB,
    device_id      BLOB,
    seq            INTEGER,
    removed_at_ms  INTEGER NOT NULL,
    kept_ms        INTEGER NOT NULL DEFAULT 0,
    looked_at_ms   INTEGER NOT NULL DEFAULT 0,
    asked_at_ms    INTEGER,
    ask_after_ms   INTEGER NOT NULL DEFAULT 0,
    collected      INTEGER NOT NULL DEFAULT 0,
    erased_at_ms   INTEGER,
    lost_at_ms     INTEGER
) WITHOUT ROWID;

CREATE TABLE blob_returns (
    blob_id      BLOB PRIMARY KEY,
    stream_id    BLOB,
    device_id    BLOB,
    seq          INTEGER,
    settled      INTEGER NOT NULL,
    asked_at_ms  INTEGER
) WITHOUT ROWID;

CREATE TABLE blob_checks (
    blob_id  BLOB PRIMARY KEY
) WITHOUT ROWID;

INSERT OR IGNORE INTO blob_checks (blob_id)
    SELECT blob_id FROM attachments
    UNION SELECT thumbnail_blob_id FROM attachments WHERE thumbnail_blob_id IS NOT NULL;

ALTER TABLE blob_cache ADD COLUMN complete INTEGER NOT NULL DEFAULT 1;
ALTER TABLE blob_uploads ADD COLUMN last_error TEXT;

CREATE INDEX attachments_by_blob ON attachments (blob_id);
CREATE INDEX attachments_by_thumbnail_blob ON attachments (thumbnail_blob_id)
    WHERE thumbnail_blob_id IS NOT NULL;
