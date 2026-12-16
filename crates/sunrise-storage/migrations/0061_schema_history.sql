-- 0061: which build migrated this vault, and when.
--
-- Why
-- ---
--
-- `schema_meta` holds one row: the version the vault is at now. When a
-- migration goes wrong on a user's only copy, the question a bug report has to
-- answer is which build ran it, and the stamp cannot say: the next build to
-- open the vault overwrites it. A version number does not name a build
-- either, because a dogfooded build sits between two releases.
--
-- What this adds
-- --------------
--
-- `schema_history`: one row per migration the vault runs, written by
-- `Db::run_migrations` after the batch and inside its transaction. A row is
-- the migration's id (the `storage_v` it brought the vault to), the opener's
-- clock in Unix milliseconds (0 for an opener with none), and the commit the
-- build came from, `-dirty` appended when it was (`unknown` for a build with
-- no stamp). Nothing ever updates or deletes a row.
--
-- It starts empty here, and the batch that runs this migration then records
-- it and every migration before it in the same batch: a fresh vault's history
-- runs from the baseline, and an older vault's from the upgrade that brought
-- it here. No row is otherwise rewritten and no projection moves.
--
-- No key on `storage_v`, deliberately. A restored pre-migration copy migrates
-- again, and an insert that refused a second row would fail the open over a
-- record.

CREATE TABLE schema_history (
    storage_v       INTEGER NOT NULL,
    applied_at_ms   INTEGER NOT NULL,
    build_commit    TEXT NOT NULL
);
