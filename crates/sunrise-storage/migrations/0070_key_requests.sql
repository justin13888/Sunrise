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
