//! Bringing a vault's schema to this build's `STORAGE_V`: the migration runner
//! and the refusals in front of it.

use super::{Db, DbError};
use crate::backup::NO_FILESYSTEM;
use crate::migrations::{BASELINE_STORAGE_V, MIGRATIONS};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use sunrise_cbor::version::STORAGE_V;
#[cfg(test)]
use sunrise_crypto::keys::VaultRootKey;
use sunrise_error::ErrorCode;

/// The build and the moment that migrate a vault, which every migration it
/// runs records in `schema_history`.
///
/// Storage has no clock and no build stamp of its own: a crate this deep that
/// embedded the commit would be rebuilt, with everything above it, on every
/// commit. So the opener hands both in. `sunrise-core` passes
/// `CoreConfig::build_commit` and its injected clock; [`Db::open`] and the
/// other opens without a stamp record [`Self::UNKNOWN`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MigrationStamp<'a> {
    /// The commit the migrating build was built from, `-dirty` appended when
    /// it was (`sunrise-build-stamp`'s describe string), or `unknown`.
    pub commit: &'a str,
    /// Unix milliseconds by the opener's clock; 0 when it has none.
    pub now_ms: u64,
}

impl MigrationStamp<'static> {
    /// No build and no clock: what a test, a benchmark or a tool that opens
    /// a vault through [`Db::open`] records.
    pub const UNKNOWN: Self = Self {
        commit: "unknown",
        now_ms: 0,
    };
}

/// One row of a vault's migration history: a migration it ran, when, and
/// which build ran it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationRecord {
    /// The migration's id, which is the `storage_v` it brought the vault to.
    pub storage_v: u32,
    /// [`MigrationStamp::now_ms`] of the open that ran it.
    pub applied_at_ms: u64,
    /// [`MigrationStamp::commit`] of the open that ran it.
    pub commit: String,
}

/// Where [`Db::ensure_schema`] keeps the copy it takes before a migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreMigrationCopy {
    /// `<vault>.pre-v<from>.bak` beside the file, deleted by the next open
    /// that finds it current: a shared replica's, or a tool's.
    Beside,
    /// A [`crate::SnapshotKind::PreMigration`] snapshot in
    /// `<vault dir>/snapshots/`, which no open deletes and retention prunes
    /// after 90 days: the account vault's ([`Db::open_vault`]).
    Snapshot,
}

/// What [`Db::ensure_schema`] found, and the copy it took.
#[derive(Debug)]
pub(crate) enum Schema {
    /// No schema: every migration ran over an empty file.
    Created,
    /// An older schema, migrated under the copy at this path (`None` for a
    /// connection with no file, and on the web).
    Upgraded(Option<PathBuf>),
    /// This build's.
    Current,
}

impl Schema {
    /// The copy taken, if one was.
    pub(crate) fn taken_backup(self) -> Option<PathBuf> {
        match self {
            Self::Upgraded(taken) => taken,
            Self::Created | Self::Current => None,
        }
    }
}

impl Db {
    /// Create an encrypted vault at `path` whose schema is exactly what this
    /// build's migrations produce at `target_v`, stamped at `target_v`.
    ///
    /// Test-only, and it stays that way. Nothing a user runs has a reason to
    /// write a vault at a version this binary has already migrated past; the
    /// one caller is the fixture generator in `crate::vault_fixtures`, which
    /// needs to produce a genuine old vault so the migration chain can be run
    /// against one.
    ///
    /// It lives here rather than in that module because keying a database is
    /// this type's private business. A fixture built by re-deriving the
    /// SQLCipher key in the test would prove that *some* derivation opens the
    /// file, not that `Db::open`'s does — and the day the derivation changed,
    /// the generator would go on producing files `Db::open` refuses.
    #[cfg(test)]
    pub(crate) fn create_at_storage_v(
        path: &Path,
        vault_root: &VaultRootKey,
        target_v: u32,
    ) -> Result<Self, DbError> {
        let mut db = Self::open_unmigrated(path, vault_root)?;
        let tx = db.conn.transaction()?;
        for m in MIGRATIONS.iter().filter(|m| m.id <= target_v) {
            tx.execute_batch(m.sql)
                .map_err(|source| DbError::Migration {
                    id: m.id,
                    name: m.name,
                    source,
                })?;
        }
        tx.execute(
            "UPDATE schema_meta SET storage_v = ?, applied_at_ms = ?",
            rusqlite::params![target_v, 0],
        )?;
        tx.commit()?;
        Ok(db)
    }

    /// Bring the schema to this build's `STORAGE_V`, and say what it found
    /// and the pre-migration copy it took.
    ///
    /// `vault` is the file behind `conn`, or `None` for a connection with no
    /// file. It is what an upgrade is copied from first and what a current
    /// open deletes the copies beside.
    ///
    /// `repairing` is [`Self::open_for_repair`]'s open, whose caller has not
    /// checked the file: an upgrade is checked here before it starts, and a
    /// current open keeps the copies beside it, among them the one the repair
    /// has just taken.
    ///
    /// `stamp` is what the migrations it runs record in `schema_history`,
    /// and `copy` where the pre-migration copy goes.
    pub(crate) fn ensure_schema(
        conn: &mut Connection,
        vault: Option<&Path>,
        repairing: bool,
        stamp: MigrationStamp<'_>,
        copy: PreMigrationCopy,
    ) -> Result<Schema, DbError> {
        // Detect existing schema by probing for `schema_meta`.
        let exists: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'schema_meta'",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);
        let binary_v: u32 = u32::from(STORAGE_V);
        if exists == 0 {
            // Nothing to back up: there is no data yet.
            Self::run_migrations(conn, 0, binary_v, "fresh", stamp)?;
            Self::quick_check(conn, vault.is_some())?;
            return Ok(Schema::Created);
        }

        let db_v: u32 =
            conn.query_row("SELECT storage_v FROM schema_meta", [], |row| row.get(0))?;
        if db_v > binary_v {
            return Err(DbError::StorageVTooNew { db_v, binary_v });
        }
        // A vault stamped below the baseline cannot be carried forward: the
        // incremental migrations that once described its shape were collapsed
        // into `0013_baseline.sql` and deleted (ADR-0018). Refusing loudly is
        // the only honest answer — running the baseline over it would try to
        // CREATE tables that already exist, and skipping it would hand the
        // engine a schema missing half its columns.
        if db_v > 0 && db_v < BASELINE_STORAGE_V {
            tracing::error!(
                ev = "db.migrate.refused",
                from_v = u64::from(db_v),
                to_v = u64::from(binary_v),
                err_code = "STORAGE_V_TOO_OLD",
                err_kind = "permanent",
                retryable = false,
                "vault predates the storage baseline"
            );
            return Err(DbError::StorageVPreBaseline {
                db_v,
                baseline_v: BASELINE_STORAGE_V,
            });
        }
        if db_v < binary_v {
            // A failed check must not start a migration (rule 3). An ordinary
            // open has checked already.
            if repairing {
                Self::quick_check(conn, vault.is_some())?;
            }
            // No backup, no migration: a copy that cannot be made returns
            // here with the vault still at `db_v`. The web vault alone is
            // migrated without one, under its transaction: nothing there can
            // place a copy or put one back (`docs/04-storage/migrations.md`
            // §Migration rigor rule 2).
            let taken = match (vault.filter(|_| !NO_FILESYSTEM), copy) {
                (Some(vault), PreMigrationCopy::Beside) => {
                    Self::back_up(conn, vault, db_v)?;
                    Some(Self::backup_path(vault, db_v))
                }
                (Some(vault), PreMigrationCopy::Snapshot) => {
                    Some(Self::back_up_as_snapshot(conn, vault, db_v, stamp)?)
                }
                (None, _) => None,
            };
            Self::run_migrations(conn, db_v, binary_v, "upgrade", stamp)?;
            Self::quick_check(conn, vault.is_some())?;
            return Ok(Schema::Upgraded(taken));
        }
        // Current, and the caller's `quick_check` passed: this is the open
        // that proves a migrated or rebuilt vault usable, so its copies have
        // done their job. A pre-migration snapshot is not one of them: it is
        // kept for retention to prune, and so is a `.pre-v<n>.bak` an older
        // build left beside an account vault.
        if let Some(vault) = vault.filter(|_| !repairing) {
            Self::remove_backups(vault, copy == PreMigrationCopy::Beside);
        }
        Ok(Schema::Current)
    }

    /// Apply every migration with `id > from_v` in ascending order inside ONE
    /// transaction, then pin `schema_meta.storage_v` to `to_v` and record each
    /// one in `schema_history` under `stamp`.
    ///
    /// The history is written after the batch, inside the same transaction,
    /// so a fresh vault's rows for the migrations before `schema_history`
    /// existed are there too, and a batch that rolls back records nothing.
    ///
    /// Migrations are logged because they are the one storage operation that
    /// can leave a user unable to open their vault at all, and the failure
    /// arrives with no UI to report it through. Nothing here touches row
    /// content: only migration ids, names, and versions.
    fn run_migrations(
        conn: &mut Connection,
        from_v: u32,
        to_v: u32,
        mode: &'static str,
        stamp: MigrationStamp<'_>,
    ) -> Result<(), DbError> {
        tracing::info!(
            ev = "db.migrate.start",
            from_v = u64::from(from_v),
            to_v = u64::from(to_v),
            mode,
            "applying migrations"
        );
        let tx = conn.transaction()?;
        for m in MIGRATIONS.iter().filter(|m| m.id > from_v) {
            tx.execute_batch(m.sql).map_err(|source| {
                tracing::error!(
                    ev = "db.migrate.failed",
                    from_v = u64::from(from_v),
                    to_v = u64::from(m.id),
                    err_code = %ErrorCode::StorageMigrationFailed,
                    err_kind = "permanent",
                    retryable = false,
                    cause = %source,
                    "migration failed"
                );
                DbError::Migration {
                    id: m.id,
                    name: m.name,
                    source,
                }
            })?;
        }
        // SQLite's integers are signed; a clock past 2^63 ms is not one.
        let now_ms = i64::try_from(stamp.now_ms).unwrap_or(i64::MAX);
        tx.execute(
            "UPDATE schema_meta SET storage_v = ?, applied_at_ms = ?",
            rusqlite::params![to_v, now_ms],
        )?;
        {
            let mut record = tx.prepare(
                "INSERT INTO schema_history (storage_v, applied_at_ms, build_commit) \
                 VALUES (?, ?, ?)",
            )?;
            for m in MIGRATIONS.iter().filter(|m| m.id > from_v) {
                record.execute(rusqlite::params![m.id, now_ms, stamp.commit])?;
            }
        }
        tx.commit()?;
        tracing::info!(
            ev = "db.migrate.ok",
            from_v = u64::from(from_v),
            to_v = u64::from(to_v),
            mode,
            "migrations applied"
        );
        Ok(())
    }

    /// Every migration this vault has run since it recorded its history,
    /// oldest first: the build that ran each one and when.
    ///
    /// A vault created at `STORAGE_V` 61 or later holds a row for every
    /// migration from the baseline on. One that was older when it reached 61
    /// holds rows from that upgrade on, because the history began then.
    pub fn migration_history(&self) -> Result<Vec<MigrationRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT storage_v, applied_at_ms, build_commit FROM schema_history \
             ORDER BY rowid",
        )?;
        let rows = stmt.query_map([], |row| {
            let applied_at_ms: i64 = row.get(1)?;
            Ok(MigrationRecord {
                storage_v: row.get(0)?,
                applied_at_ms: u64::try_from(applied_at_ms).unwrap_or(0),
                commit: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}
