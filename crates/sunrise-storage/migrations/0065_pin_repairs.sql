-- 0065: what a device remembers of the snapshot records the relay pins
-- (issue #1538, ADR-0084, docs/04-storage/compaction.md §Repairing a pin).
--
-- Why
-- ---
--
-- A device puts right a pinned record that has long lacked ops it holds. When
-- it last looked, and how often that failed, was in memory, so an app that
-- starts often asked again each time, and sealed and uploaded a whole record
-- each time the relay refused one.
--
-- What this adds
-- --------------
--
-- `pin_repairs`, one row per stream whose pin was looked at:
--
-- - `next_look_ms`: the pin is not looked at again before this.
-- - `failures`, `retry_at_ms`: failures in a row, and the end of the wait the
--   last one began.
-- - `forked`: the devices, sixteen bytes each, that a pinned record had another
--   chain of than this vault.
-- - `added`: those of them whose side here is in a record this device pinned.
--   Then a record with the other chain is complete, so that two devices do not
--   replace each other's record for good.
-- - `adds`: how many records it pinned to repair a stream with a fork in it,
--   which is bounded for the same reason.
--
-- Local only: no op carries it, and a device that loses it asks once more.

CREATE TABLE pin_repairs (
    stream_id     BLOB PRIMARY KEY,
    next_look_ms  INTEGER NOT NULL DEFAULT 0,
    failures      INTEGER NOT NULL DEFAULT 0,
    retry_at_ms   INTEGER NOT NULL DEFAULT 0,
    forked        BLOB NOT NULL DEFAULT x'',
    added         BLOB NOT NULL DEFAULT x'',
    adds          INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;
