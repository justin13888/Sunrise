-- 0059: a shared Stream's waiting envelopes keyed by their bytes as well as
-- the device and `seq` they claim (#1346, ADR-0076 §3).
--
-- 0057 keyed `shared_stream_pending` on `(granter_identity_id, stream_id,
-- device_id, seq)`, and the core kept a waiting envelope with `INSERT OR
-- IGNORE`. A waiting envelope has verified nothing: its device and `seq` are
-- read from its own header, before the cert or key that would verify it has
-- landed. So an envelope that claimed a real writer's device and `seq` and
-- arrived first held the row, the real envelope for them arriving later was
-- ignored, and once the cert landed the forgery was refused and dropped and
-- the real op was never applied.
--
-- The key now ends in `envelope`, the envelope's bytes: two envelopes that
-- claim the same device and `seq` and differ in any byte are two rows, each
-- read again when a cert or key lands, and the one that verifies applies. The
-- same bytes delivered twice are still one row. In a `WITHOUT ROWID` table
-- the key is the row, so the bytes are stored once, as they were. The caps
-- per share and across every share, and the thirty-day age, still bound what
-- waits.
--
-- Every row 0057 kept is copied as it is: no two of them share a key, since
-- the new key is the old one with a column added.
CREATE TABLE shared_stream_pending_by_envelope (
    granter_identity_id BLOB    NOT NULL,
    stream_id           BLOB    NOT NULL,
    device_id           BLOB    NOT NULL,
    seq                 INTEGER NOT NULL,
    envelope            BLOB    NOT NULL,
    received_at_ms      INTEGER NOT NULL,
    PRIMARY KEY (granter_identity_id, stream_id, device_id, seq, envelope)
) WITHOUT ROWID;

INSERT INTO shared_stream_pending_by_envelope
    (granter_identity_id, stream_id, device_id, seq, envelope, received_at_ms)
SELECT granter_identity_id, stream_id, device_id, seq, envelope, received_at_ms
FROM shared_stream_pending;

DROP TABLE shared_stream_pending;

ALTER TABLE shared_stream_pending_by_envelope RENAME TO shared_stream_pending;
