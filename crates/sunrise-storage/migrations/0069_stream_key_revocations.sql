-- 0069: which revocations each Stream key comes after (issue #1600, ADR-0041
-- section "Decision" 4).
--
-- A device that is sent an epoch, and not the revocation it was minted for, takes
-- the revoked device for a member and would answer its certificate with the epoch.
-- Whoever sends a key now names the revocations it knew of
-- (`KeyEnvelopePayload.after`).
--
-- One row here is one such statement: `named_by` says that it knew `revoked_by`
-- had revoked `device_id`, at the revocation's own HLC, and whether the account
-- identity signed that (`by_identity`). That is what `device_revoke_ops` keeps of
-- a revocation, so a withdrawal of it can be told from one of an earlier one, or
-- of the other kind. `revoked_by` is sixteen zero bytes where `named_by` had no
-- revocation to name. As in `stream_key_holders`, a statement is stored whoever
-- makes it, and believed while `named_by` is not in `device_read_bounds`.
--
-- `stream_key_identities` says the same way which account identity `named_by` was
-- under, or was told the key goes with. A device that does not know it does not
-- seal the key to the identity it does know. Sixteen zero bytes are an identity
-- `named_by` had not moved to yet.
--
-- `shut_out_identities` is the account identities that were replaced without handing
-- the next one to whoever holds them. It is derived from `identity_transitions`,
-- whose links only code can verify, at each open and with each transition. A key said
-- to go with one of them is read with and not written under.
--
-- The first two start empty. A build before this one took envelopes that say either and
-- ignored that, so the first open after this migration reads them again from the
-- op log, and `stream_key_statements_read` then has its one row.
CREATE TABLE stream_key_revocations (
    stream_id      BLOB    NOT NULL,
    epoch          INTEGER NOT NULL,
    key_id         BLOB    NOT NULL,
    named_by       BLOB    NOT NULL,
    device_id      BLOB    NOT NULL,
    revoked_by     BLOB    NOT NULL,
    by_identity    INTEGER NOT NULL,
    op_hlc_ms      INTEGER NOT NULL,
    op_hlc_logical INTEGER NOT NULL,
    PRIMARY KEY (stream_id, epoch, key_id, named_by, device_id, revoked_by, by_identity)
) WITHOUT ROWID;

CREATE TABLE stream_key_identities (
    stream_id   BLOB    NOT NULL,
    epoch       INTEGER NOT NULL,
    key_id      BLOB    NOT NULL,
    named_by    BLOB    NOT NULL,
    identity_id BLOB    NOT NULL,
    PRIMARY KEY (stream_id, epoch, key_id, named_by, identity_id)
) WITHOUT ROWID;

CREATE TABLE shut_out_identities (
    identity_id BLOB PRIMARY KEY NOT NULL
) WITHOUT ROWID;

CREATE TABLE stream_key_statements_read (
    id INTEGER PRIMARY KEY CHECK (id = 1)
);
