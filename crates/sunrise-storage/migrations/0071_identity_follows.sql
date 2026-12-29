-- 0071: who followed which replacement of the account identity, and which devices this
-- one paired (issues #1642 and #1645, ADR-0089).
--
-- One row is the first word of `device_id` on what replaced `from_identity_id`: the one
-- at the lowest `seq` of that device's own log. Where an identity has several
-- replacements, these decide between them.
CREATE TABLE identity_follows (
    from_identity_id BLOB    NOT NULL,
    device_id        BLOB    NOT NULL,
    to_identity_id   BLOB    NOT NULL,
    seq              INTEGER NOT NULL,
    PRIMARY KEY (from_identity_id, device_id)
) WITHOUT ROWID;

-- A device this one paired never held the account's recovery key. Of any other device
-- this one cannot tell, and removing it retires the recovery code. Nothing says so of a
-- device paired before this migration.
CREATE TABLE paired_here (
    device_id BLOB NOT NULL PRIMARY KEY
) WITHOUT ROWID;
