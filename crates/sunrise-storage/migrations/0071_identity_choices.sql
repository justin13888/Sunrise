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
-- Whether the person was shown this one when they chose. Any other is asked about.
ALTER TABLE identity_transitions ADD COLUMN answered INTEGER NOT NULL DEFAULT 0;
CREATE INDEX identity_transitions_by_arrival
    ON identity_transitions (from_identity_id, arrived, emitter_device_id);

-- A device this one paired never held the account's recovery key. Of any other device
-- this one cannot tell, and removing it retires the recovery code. Nothing says so of a
-- device paired before this migration.
CREATE TABLE paired_here (
    device_id BLOB NOT NULL PRIMARY KEY
) WITHOUT ROWID;
