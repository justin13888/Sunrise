-- 0070: how often a Stream key was asked for (issue #1622, ADR-0088).
--
-- A device that lacks a key asks the others to seal it to it again
-- (`DeviceKeyRequest`). One row counts how often `device_id` asked for the keys at
-- `(stream_id, epoch)`, and says when it last did. Where that is this device, the row is
-- what it asked for; for another device it is what this one answered. Neither side does
-- it again before a wait that doubles each time, so a relay that holds the answers back,
-- or a member that asks for what it has, makes no endless traffic.
CREATE TABLE key_requests (
    device_id BLOB    NOT NULL,
    stream_id BLOB    NOT NULL,
    epoch     INTEGER NOT NULL,
    n         INTEGER NOT NULL,
    last_ms   INTEGER NOT NULL,
    PRIMARY KEY (device_id, stream_id, epoch)
) WITHOUT ROWID;

-- The account identities that were replaced: every link of the chain before the last, and
-- every sibling that lost to one. Derived as `shut_out_identities` is (migration 0069),
-- and wider: that one leaves out an identity whose holder was handed the next.
CREATE TABLE replaced_identities (
    identity_id BLOB PRIMARY KEY NOT NULL
) WITHOUT ROWID;

-- The devices whose word on a Stream key counts for nothing, and which nobody writes for
-- (ADR-0041 section "Decision 4", issue #1643): one whose reads are bounded, and one
-- whose certificate is of an identity that was replaced. A replacement certifies every
-- device it keeps. Whoever holds the old identity's secret can certify as many as it
-- likes, and no revocation names those.
CREATE VIEW cut_off_devices (device_id) AS
    SELECT device_id FROM device_read_bounds
    UNION
    SELECT d.device_id FROM devices d
    JOIN replaced_identities r ON r.identity_id = d.identity_id;
