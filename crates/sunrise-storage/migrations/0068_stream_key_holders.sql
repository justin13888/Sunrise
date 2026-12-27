-- 0068: who is said to hold each Stream key, and who says so (issues #1558,
-- #1559 and #1574, ADR-0041 section "Decision" 4).
--
-- Two tables answered this before, and neither whole.
--
-- * `stream_key_senders` (0029) held the devices that delivered a key here,
--   and since #1550 the ones an envelope named beside its sender. It did not
--   say who had named them, so a claim a cut-off device made about an honest
--   key could not be told from an honest device's own.
-- * `key_envelope_recipients` (0018) held the devices an epoch was sealed to.
--   It had no key id, so it could not say which of two keys at one epoch they
--   were sent, and nothing that chose a key to write under read it. A key an
--   unaware device had sealed to a revoked one therefore stayed live.
--
-- One row here is one statement: `named_by` says that `holder_device_id` has
-- the key. A device that seals a key to another says so of the recipient. A
-- device that sends this one a key proves it of itself, and the two columns
-- are then equal. A statement is stored whoever makes it, and is believed
-- while `named_by` is not in `device_read_bounds` or the row is such a proof.
-- So what is believed does not depend on the order in which the statements and
-- the revocations around them arrived.
--
-- `stream_key_origins` says who made a key, and so which keys these statements
-- are complete for. A device since cut off can plant a key with a build that
-- passes it on and names nobody (`core-v0.2.0`), and the key then arrives as that
-- build's own. A row there says that `named_by` had it from `made_by`, or is it.
-- `known_from_seq` is 0 where the envelope said so. Otherwise it is the `seq` of
-- the vault-meta op that shows `named_by` made the key, and the row holds once
-- everything that device wrote up to it is here (`sync_cursors`): the statements
-- about whom it gave the key to come before it. While any device is cut off, a
-- key with no such row is not written under.
--
-- The epochs in this table are also how far a Stream is known to have got,
-- whether or not this device holds a key there (`Keychain::counted_epoch_tx`).
--
-- The seed
-- --------
--
-- Every row of 0029 becomes a proof. Every recipient of 0018 becomes a holder
-- of each key this device has at that epoch, which is one key almost always;
-- where there are two it says too much, and the cost is one rotation. Nobody
-- can be named as the author of those, so `named_by` is empty, which is no
-- device's id and so is never bounded. This device itself is left out: that it
-- holds the key is the `stream_keys` row.
--
-- `stream_key_origins` starts empty, because no older row says it. So in a vault
-- that has cut a device off, a Stream whose live key came from another device
-- gets an epoch, once: from the first write to it, or after a week without one.
--
-- The two older tables stay as they are and are neither read nor written.
CREATE TABLE stream_key_holders (
    stream_id        BLOB    NOT NULL,
    epoch            INTEGER NOT NULL,
    key_id           BLOB    NOT NULL,
    holder_device_id BLOB    NOT NULL,
    named_by         BLOB    NOT NULL,
    PRIMARY KEY (stream_id, epoch, key_id, holder_device_id, named_by)
) WITHOUT ROWID;

CREATE TABLE stream_key_origins (
    stream_id      BLOB    NOT NULL,
    epoch          INTEGER NOT NULL,
    key_id         BLOB    NOT NULL,
    made_by        BLOB    NOT NULL,
    named_by       BLOB    NOT NULL,
    known_from_seq INTEGER NOT NULL,
    PRIMARY KEY (stream_id, epoch, key_id, made_by, named_by)
) WITHOUT ROWID;

INSERT INTO stream_key_holders (stream_id, epoch, key_id, holder_device_id, named_by)
SELECT stream_id, epoch, key_id, sender_device_id, sender_device_id
FROM stream_key_senders;

INSERT OR IGNORE INTO stream_key_holders (stream_id, epoch, key_id, holder_device_id, named_by)
SELECT k.stream_id, k.epoch, k.key_id, r.recipient, x''
FROM stream_keys k
JOIN key_envelope_recipients r ON r.stream_id = k.stream_id AND r.epoch = k.epoch
WHERE r.recipient NOT IN (SELECT device_id FROM local_identity);
