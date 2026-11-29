-- 0057: what a recipient believes about each shared Stream it reads, and the
-- envelopes of one that wait to be read (#1337, ADR-0076 §1, §3 and §4).
--
-- All four are the recipient's, keyed by the share as `held_share_keys` is:
-- the identity the share was accepted from and the *owner's* Stream id. None
-- is a row of the account's own: the ops a share reads are applied in a
-- replica of their own, a vault file per share beside this one, and these
-- tables hold only what that replica's trust roots are.
--
-- `shared_stream_readers` is the share's reader: the granter's `ID_S_pub`,
-- which the link carried and `held_share_keys` keeps only as its hash, and
-- `grant_revoked_at_ms`, set when the relay refused or ended a subscription
-- through the share's relay grant with `RELAY_GRANT_REVOKED`. From then on
-- nothing of the share is read, and what was applied stays.
--
-- `shared_stream_identities` is every identity of the owner's on a chain that
-- verified from its own genesis and held the granter's identity, and
-- `shared_stream_writers` every writer cert of the owner's devices the
-- recipient believes: the device id and `D_S_pub` an envelope of it verifies
-- under.
--
-- `shared_stream_pending` holds an envelope that verified nothing yet because
-- no key at its epoch, or no cert of its writer, was held. It is read again
-- when a cert or a key lands, and deleted once it reads or is refused, or
-- once the core's caps (per share and across every share, oldest first) or
-- its thirty-day age drop it: nothing in a waiting row has verified.
CREATE TABLE shared_stream_readers (
    granter_identity_id BLOB    NOT NULL,
    stream_id           BLOB    NOT NULL,
    granter_id_s_pub    BLOB    NOT NULL,
    grant_revoked_at_ms INTEGER,
    PRIMARY KEY (granter_identity_id, stream_id)
) WITHOUT ROWID;

CREATE TABLE shared_stream_identities (
    granter_identity_id BLOB NOT NULL,
    stream_id           BLOB NOT NULL,
    identity_id         BLOB NOT NULL,
    id_s_pub            BLOB NOT NULL,
    PRIMARY KEY (granter_identity_id, stream_id, identity_id)
) WITHOUT ROWID;

CREATE TABLE shared_stream_writers (
    granter_identity_id BLOB NOT NULL,
    stream_id           BLOB NOT NULL,
    device_id           BLOB NOT NULL,
    d_s_pub             BLOB NOT NULL,
    PRIMARY KEY (granter_identity_id, stream_id, device_id)
) WITHOUT ROWID;

CREATE TABLE shared_stream_pending (
    granter_identity_id BLOB    NOT NULL,
    stream_id           BLOB    NOT NULL,
    device_id           BLOB    NOT NULL,
    seq                 INTEGER NOT NULL,
    envelope            BLOB    NOT NULL,
    received_at_ms      INTEGER NOT NULL,
    PRIMARY KEY (granter_identity_id, stream_id, device_id, seq)
) WITHOUT ROWID;
