-- 0060: a read bound travels as its own op (ADR-0078, #1246).
--
-- Why
-- ---
--
-- `device_read_bounds` (0028) is a ratchet over the registers one replica
-- computed along its own arrival order, so two replicas that met an ordinary
-- revocation and the revocation of its author in different orders hold
-- different bounds. The one that met `A -> C` first bounds C; the one that met
-- `B -> A` first never does, and seals C every epoch it mints (#1167). No rule
-- over the ledger alone separates that from a revoked device back-dating a
-- revocation, so a replica now says what its own fold bounded in a
-- `device_read_bound` op, and a replica believes the claim of a sender that
-- nothing revokes, while the ordinary pair the claim names is live in its own
-- ledger.
--
-- What this adds
-- --------------
--
-- `device_read_bound_claims`: every claim this replica holds, its own
-- included, keyed `(sender, device_id, basis)` whatever the sender's
-- standing, as `device_revoke_ops` keeps every revocation. The fold reads it,
-- so whether a claim is believed does not depend on when it arrived. The stamp
-- is the greatest the triple was claimed at, which is what the per-sender cap
-- ranks by, so the cap evicts the same rows in any arrival order.
--
-- `device_read_bounds.from_claim`: the row was written by a believed claim
-- and not by this replica's own fold. Such a row is never claimed onward
-- (ADR-0078 §5), and a later fold of this replica that bounds the same device
-- clears the mark, as it clears `from_sponsor`.
--
-- `device_read_bounds.claim_sent`: this replica has already claimed the row.
-- A row of its own fold that is not marked is claimed at the first fold that
-- may claim it, which is how a vault that diverged before this migration
-- heals.
--
-- The seed
-- --------
--
-- Both columns default to 0: every existing row was written by this
-- replica's own fold or adopted from a sponsor, and none has been claimed.
-- The ledger starts empty.
ALTER TABLE device_read_bounds
    ADD COLUMN from_claim INTEGER NOT NULL DEFAULT 0 CHECK (from_claim IN (0, 1));

ALTER TABLE device_read_bounds
    ADD COLUMN claim_sent INTEGER NOT NULL DEFAULT 0 CHECK (claim_sent IN (0, 1));

CREATE TABLE device_read_bound_claims (
    sender         BLOB    NOT NULL,
    device_id      BLOB    NOT NULL,
    basis          BLOB    NOT NULL,
    op_hlc_ms      INTEGER NOT NULL,
    op_hlc_logical INTEGER NOT NULL,
    recorded_at_ms INTEGER NOT NULL,
    PRIMARY KEY (sender, device_id, basis)
) WITHOUT ROWID;
