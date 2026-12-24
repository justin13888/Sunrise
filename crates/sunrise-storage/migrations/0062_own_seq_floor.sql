-- 0062: sequence numbers this device must not sign again after a restore
-- (issue #1460, ADR-0079, docs/04-storage/snapshots.md §Restoring).
--
-- Why
-- ---
--
-- A device's next `seq` in a stream is one past the last op of its own that
-- the log holds. Putting an older copy of the vault back shortens that log,
-- so the next edit took a position whose op the device had already sent. A
-- peer keeps the first op it holds at a position and never applies another,
-- so the edit reached nobody.
--
-- What this adds
-- --------------
--
-- `own_seq_floor`: the highest `seq` the file a restore replaced had used, one
-- row per stream. The next `seq` is above it. The empty stream id stands for
-- every stream: it is written when the replaced file cannot be read, so its
-- streams cannot be named either. A floor never falls. It says nothing about
-- the ops below it, unlike `compaction_floor`: they may still be missing here.

CREATE TABLE own_seq_floor (
    stream_id  BLOB PRIMARY KEY,
    seq        INTEGER NOT NULL
) WITHOUT ROWID;
