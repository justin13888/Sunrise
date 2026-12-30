-- 0071: which replacement of the account identity this device follows, and which devices
-- it paired (issues #1642 and #1645, ADR-0089).
--
-- One row is written when this device takes a replacement of `from_identity_id`, and only
-- the person changes it after that. It is this device's own and does not sync.
CREATE TABLE identity_choices (
    from_identity_id BLOB NOT NULL PRIMARY KEY,
    to_identity_id   BLOB NOT NULL
) WITHOUT ROWID;

-- The order in which the replacements arrived here, because the first one is taken. One
-- from before this migration has 0, and the order of ADR-0037 is between those.
ALTER TABLE identity_transitions ADD COLUMN arrived INTEGER NOT NULL DEFAULT 0;
-- 0 until the person was shown this one when they chose; any such one is asked about.
-- 1 after that, and more where they were told of a removal then: 2 of its maker's own, and
-- 4 of one by a device on its list that does not count here. What they were not told of is
-- asked about once more.
ALTER TABLE identity_transitions ADD COLUMN answered INTEGER NOT NULL DEFAULT 0;
CREATE INDEX identity_transitions_by_arrival
    ON identity_transitions (from_identity_id, arrived, emitter_device_id);

-- When this device first heard of another, which is what the person tells two of one name
-- apart by. 0 of a device from before this migration, which cannot say.
ALTER TABLE devices ADD COLUMN first_heard_ms INTEGER;
UPDATE devices SET first_heard_ms = 0;

-- A device this one paired never held the account's recovery key. Of any other device
-- this one cannot tell, and removing it retires the recovery code. Nothing says so of a
-- device paired before this migration.
CREATE TABLE paired_here (
    device_id BLOB NOT NULL PRIMARY KEY
) WITHOUT ROWID;
