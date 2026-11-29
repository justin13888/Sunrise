-- 0058: an index on `ops (stream_id, inner_kind)`, and the set of Stream ids a
-- share grant has named (#1339).
--
-- Every write into a Stream asks whether the Stream has a share in force
-- (`Engine::has_share_in_force`), unless this device's writer cert is already
-- in the Stream's log under the live epoch, which it never is in a Stream that
-- was never shared. That asked `ops` for the vault-meta stream's
-- `share.grant` ops, and the share fold then read every grant, revocation and
-- decline there and verified each grant's signature. `ops` had indexes by
-- `(stream_id, seq)`, `(target_id, device_id, seq)`, `ts_ms` and unapplied
-- rows, and none on `inner_kind`, so each of those reads walked every
-- vault-meta op, on every write.
--
-- `ops_by_stream_inner_kind` serves the share fold's read of the vault-meta
-- stream by kind and the writer-cert lookup in a Stream by kind. It is one
-- b-tree over a 16-byte blob and a short text, written on every op insert.
--
-- `share_named_streams` is every Stream id a decodable `share.grant` op in
-- the log has named, whether or not the share fold believes the grant today:
-- a superset of the Streams with a share in force. A Stream not in it has no
-- share in force, so the check answers without the fold. The engine adds a
-- row where it logs a grant of its own and where it applies one it received;
-- no row is ever removed, since a revoked share leaves its grant in the log.
--
-- A grant is sealed inside its envelope, so this migration cannot read which
-- Stream one names. Where the log already holds a `share.grant` op, it writes
-- the empty blob instead, which no Stream id is: it means every Stream may be
-- named, and the check runs the fold, as it did before, until the engine has
-- read every grant in the log and replaced it with the Stream ids they name.
CREATE INDEX ops_by_stream_inner_kind ON ops (stream_id, inner_kind);

CREATE TABLE share_named_streams (
    stream_id BLOB PRIMARY KEY NOT NULL
) WITHOUT ROWID;

INSERT INTO share_named_streams (stream_id)
SELECT X'' WHERE EXISTS (SELECT 1 FROM ops WHERE inner_kind = 'share.grant');
