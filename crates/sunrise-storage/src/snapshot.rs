//! Snapshots of a vault: whole, encrypted, verifiable copies kept in
//! `<vault dir>/snapshots/`, which can be opened read-only and put back
//! (`docs/04-storage/snapshots.md`).
//!
//! A snapshot is three things under one id, `<UTC time>-v<storage_v>-<kind>`:
//!
//! - `<id>.db`: the vault at that moment, written with `VACUUM INTO` under the
//!   vault's own SQLCipher key, in rollback-journal mode so that a read-only
//!   open writes nothing beside it;
//! - `<id>.json`: its sidecar ([`SnapshotMeta`]), written last, so a snapshot
//!   with no sidecar is one a crash cut short and is never listed;
//! - `<id>.blobs/`: a hard link to every attachment chunk the vault held,
//!   laid out as `blobs/` is. Chunks are content-addressed and never written
//!   in place (`BlobStore::put_chunk` writes a temporary file and renames it
//!   over the old name), so a link keeps the snapshot's bytes whatever blob
//!   GC or cache eviction later does to `blobs/`: deleting the live name only
//!   drops one link. A file system with no hard links gets a copy instead.
//!
//! The sidecar's `sha256` is SHA-256 of `<id>.db`, so `shasum -a 256` checks
//! a snapshot with nothing from Sunrise. It is a digest for a person, not the
//! protocol: protocol hashing stays BLAKE3 (ADR-0004).

pub mod retention;

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sunrise_cbor::version::STORAGE_V;
use sunrise_crypto::keys::VaultRootKey;

use crate::backup::{parent_of, remove_if_present, sibling, sync_file, sync_parent, WAL};
use crate::db::{Db, DbError, MigrationStamp};
use crate::migrations::BASELINE_STORAGE_V;

/// The directory beside `vault.db` that holds its snapshots.
pub const SNAPSHOTS_DIR: &str = "snapshots";

/// Why a snapshot was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SnapshotKind {
    /// The automatic one, at most once a day.
    Daily,
    /// One a person asked for. Never pruned.
    Manual,
    /// Taken by the open that migrated the vault, before it did.
    PreMigration,
}

impl SnapshotKind {
    /// The name in ids and sidecars: `daily`, `manual`, `pre-migration`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Manual => "manual",
            Self::PreMigration => "pre-migration",
        }
    }
}

/// A snapshot's sidecar, `<id>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotMeta {
    /// Why it was taken.
    pub kind: SnapshotKind,
    /// When, RFC 3339 UTC, for a person reading the file.
    pub created_at: String,
    /// When, Unix milliseconds by the taker's clock.
    pub created_at_ms: u64,
    /// The `STORAGE_V` of the copy, which a pre-migration snapshot has
    /// below this build's.
    pub storage_v: u32,
    /// The size of `<id>.db` in bytes.
    pub size: u64,
    /// SHA-256 of `<id>.db`, lowercase hex: what `shasum -a 256` prints.
    pub sha256: String,
    /// The largest op-log row id in the copy: how far the op log reached.
    pub op_log_high_water: u64,
    /// The build that took it ([`MigrationStamp::commit`]).
    pub build_commit: String,
    /// How many attachment chunks `<id>.blobs/` holds.
    #[serde(default)]
    pub blob_chunks: u64,
}

/// A snapshot on disk ([`Db::list_snapshots`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// `<UTC time>-v<storage_v>-<kind>`, the file stem.
    pub id: String,
    /// `<id>.db`.
    pub path: PathBuf,
    /// Its sidecar.
    pub meta: SnapshotMeta,
}

impl Snapshot {
    /// `<id>.json`.
    #[must_use]
    pub fn sidecar_path(&self) -> PathBuf {
        self.path.with_extension("json")
    }

    /// `<id>.blobs/`.
    #[must_use]
    pub fn blobs_dir(&self) -> PathBuf {
        blobs_dir_of(&self.path)
    }
}

/// One thing [`Db::verify_snapshot`] found wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotProblem {
    /// The file could not be read as a database under the vault's key.
    Unreadable {
        /// SQLite's answer.
        detail: String,
    },
    /// `PRAGMA quick_check` reported damage.
    IntegrityCheck {
        /// Its first findings.
        detail: String,
    },
    /// `PRAGMA cipher_integrity_check` found pages whose HMAC does not
    /// verify.
    DamagedPages {
        /// Its first findings.
        detail: String,
    },
    /// There is no readable sidecar to check the digest against.
    NoSidecar,
    /// The file's SHA-256 is not the one its sidecar recorded.
    DigestMismatch {
        /// The sidecar's.
        expected: String,
        /// The file's.
        actual: String,
    },
}

impl std::fmt::Display for SnapshotProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreadable { detail } => write!(f, "unreadable: {detail}"),
            Self::IntegrityCheck { detail } => write!(f, "integrity check failed: {detail}"),
            Self::DamagedPages { detail } => write!(f, "damaged pages: {detail}"),
            Self::NoSidecar => f.write_str("no sidecar to check the SHA-256 against"),
            Self::DigestMismatch { expected, actual } => {
                write!(f, "SHA-256 is {actual}, the sidecar says {expected}")
            }
        }
    }
}

/// What [`Db::verify_snapshot`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotVerification {
    /// SHA-256 of the file, lowercase hex.
    pub sha256: String,
    /// Its size in bytes.
    pub size: u64,
    /// Everything wrong with it, in the order checked; empty for a sound one.
    pub problems: Vec<SnapshotProblem>,
}

impl SnapshotVerification {
    /// Whether every check passed.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.problems.is_empty()
    }
}

/// `<vault dir>/snapshots` for the vault file `vault`.
#[must_use]
pub fn snapshots_dir(vault: &Path) -> PathBuf {
    parent_of(vault).join(SNAPSHOTS_DIR)
}

/// `<id>.blobs` beside the snapshot file `path`.
fn blobs_dir_of(path: &Path) -> PathBuf {
    path.with_extension("blobs")
}

/// SHA-256 and size of the file at `path`, read in 64 KiB pieces.
fn sha256_of(path: &Path) -> std::io::Result<(String, u64)> {
    let mut f = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        size += n as u64;
    }
    Ok((hex(&hasher.finalize()), size))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// `ms` as `YYYYMMDDTHHMMSSZ` and as RFC 3339, both UTC.
fn utc_stamps(ms: u64) -> (String, String) {
    let secs = ms / 1000;
    let days = i64::try_from(secs / 86_400).unwrap_or(i64::MAX);
    let rem = secs % 86_400;
    let (y, mo, d) = civil_from_days(days);
    let (h, mi, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    (
        format!("{y:04}{mo:02}{d:02}T{h:02}{mi:02}{s:02}Z"),
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z"),
    )
}

/// The first id for a snapshot taken at `ms` that no file in `dir` uses.
fn free_id(dir: &Path, ms: u64, storage_v: u32, kind: SnapshotKind) -> String {
    let (ts, _) = utc_stamps(ms);
    let base = format!("{ts}-v{storage_v}-{}", kind.as_str());
    let taken = |id: &str| {
        let p = dir.join(format!("{id}.db"));
        p.exists() || p.with_extension("json").exists() || blobs_dir_of(&p).exists()
    };
    if !taken(&base) {
        return base;
    }
    (2..=u32::MAX)
        .map(|n| format!("{base}-{n}"))
        .find(|id| !taken(id))
        .unwrap_or(base)
}

/// Write `bytes` to `path` durably: a temporary file, fsynced, renamed.
fn write_durably(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = sibling(path, ".tmp");
    let write = || -> std::io::Result<()> {
        fs::write(&tmp, bytes)?;
        sync_file(&tmp)?;
        fs::rename(&tmp, path)?;
        sync_parent(path)
    };
    write().inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// Give `to` every chunk under `from` that it does not already have: a hard
/// link where the file system allows one, a copy where it does not. Returns
/// how many chunks `to` holds of `from`'s. A half-written chunk
/// (`*.bin.tmp`) is skipped; a missing `from` is no chunks.
pub(crate) fn link_chunks(from: &Path, to: &Path) -> std::io::Result<u64> {
    let mut n = 0u64;
    let entries = match fs::read_dir(from) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        let ty = entry.file_type()?;
        if ty.is_dir() {
            n += link_chunks(&src, &dst)?;
        } else if ty.is_file() && src.extension().is_some_and(|e| e == "bin") {
            if !dst.exists() {
                fs::create_dir_all(to)?;
                if fs::hard_link(&src, &dst).is_err() {
                    let tmp = sibling(&dst, ".tmp");
                    fs::copy(&src, &tmp)?;
                    sync_file(&tmp)?;
                    fs::rename(&tmp, &dst)?;
                }
            }
            n += 1;
        }
    }
    Ok(n)
}

/// The proleptic Gregorian `(year, month, day)` of `days` since 1970-01-01
/// (Howard Hinnant's `civil_from_days`).
#[must_use]
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    // `d` is 1..=31 and `m` 1..=12 by construction.
    (
        y,
        u32::try_from(m).unwrap_or(1),
        u32::try_from(d).unwrap_or(1),
    )
}

/// A unique temporary path for a migrated copy of a snapshot.
fn temp_copy_path(snapshot: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let stem = snapshot
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    std::env::temp_dir().join(format!(
        "sunrise-snapshot-{}-{n}-{stem}.db",
        std::process::id()
    ))
}

/// A migrated copy of a snapshot, deleted with the connection over it.
#[derive(Debug)]
pub(crate) struct TempCopy(pub(crate) PathBuf);

impl Drop for TempCopy {
    fn drop(&mut self) {
        let _ = Db::remove_files(&self.0);
    }
}

impl Db {
    /// `<vault dir>/snapshots` for the vault file `vault`.
    #[must_use]
    pub fn snapshots_dir(vault: &Path) -> PathBuf {
        snapshots_dir(vault)
    }

    /// Write `conn`'s database to `dest`, encrypted under its own key, in
    /// rollback-journal mode, durably: under a temporary name, fsynced, then
    /// renamed, and the directory fsynced.
    pub(crate) fn snapshot_conn_to(conn: &Connection, dest: &Path) -> std::io::Result<()> {
        let tmp = sibling(dest, ".tmp");
        let copy = || -> std::io::Result<()> {
            remove_if_present(&tmp)?;
            let to = tmp.to_str().ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "the snapshot path is not UTF-8, which VACUUM INTO needs",
                )
            })?;
            conn.execute("VACUUM INTO ?1", [to])
                .map_err(std::io::Error::other)?;
            // `VACUUM INTO` keeps the source's WAL mode in the header, and a
            // read-only open of a WAL file creates `-wal` and `-shm` beside
            // it. Attached without a key, the copy is read under the main
            // database's.
            conn.execute("ATTACH DATABASE ?1 AS sunrise_snapshot", [to])
                .map_err(std::io::Error::other)?;
            let mode = conn
                .query_row("PRAGMA sunrise_snapshot.journal_mode = DELETE", [], |r| {
                    r.get::<_, String>(0)
                })
                .map_err(std::io::Error::other);
            conn.execute_batch("DETACH DATABASE sunrise_snapshot")
                .map_err(std::io::Error::other)?;
            if !mode?.eq_ignore_ascii_case("delete") {
                return Err(std::io::Error::other(
                    "the snapshot would not leave WAL mode",
                ));
            }
            remove_if_present(&sibling(&tmp, WAL))?;
            remove_if_present(&sibling(&tmp, "-shm"))?;
            sync_file(&tmp)?;
            fs::rename(&tmp, dest)?;
            sync_parent(dest)
        };
        copy().inspect_err(|_| {
            let _ = fs::remove_file(&tmp);
        })
    }

    /// Write this vault to `dest` as a snapshot file: encrypted under the
    /// vault's own key, in rollback-journal mode, durably.
    ///
    /// # Errors
    /// [`DbError::Snapshot`] when the copy cannot be written; nothing is left
    /// at `dest`.
    pub fn snapshot_to(&self, dest: &Path) -> Result<(), DbError> {
        Self::snapshot_conn_to(&self.conn, dest).map_err(|source| DbError::Snapshot { source })
    }

    /// Take a snapshot of `conn`'s vault, the file `vault`, into its
    /// snapshots directory: the database, its attachment chunks, then the
    /// sidecar. What a failure leaves behind has no sidecar, so it is never
    /// listed, and pruning removes it.
    pub(crate) fn snapshot_conn(
        conn: &Connection,
        vault: &Path,
        kind: SnapshotKind,
        stamp: MigrationStamp<'_>,
    ) -> std::io::Result<Snapshot> {
        let dir = snapshots_dir(vault);
        fs::create_dir_all(&dir)?;
        let storage_v: u32 = conn
            .query_row("SELECT storage_v FROM schema_meta", [], |r| r.get(0))
            .map_err(std::io::Error::other)?;
        let high_water: i64 = conn
            .query_row("SELECT coalesce(max(rowid), 0) FROM ops", [], |r| r.get(0))
            .map_err(std::io::Error::other)?;
        let id = free_id(&dir, stamp.now_ms, storage_v, kind);
        let path = dir.join(format!("{id}.db"));
        let blobs = blobs_dir_of(&path);
        let take = || -> std::io::Result<Snapshot> {
            Self::snapshot_conn_to(conn, &path)?;
            let blob_chunks = link_chunks(&parent_of(vault).join("blobs"), &blobs)?;
            let (sha256, size) = sha256_of(&path)?;
            let meta = SnapshotMeta {
                kind,
                created_at: utc_stamps(stamp.now_ms).1,
                created_at_ms: stamp.now_ms,
                storage_v,
                size,
                sha256,
                op_log_high_water: u64::try_from(high_water).unwrap_or(0),
                build_commit: stamp.commit.to_owned(),
                blob_chunks,
            };
            let json = serde_json::to_vec_pretty(&meta).map_err(std::io::Error::other)?;
            write_durably(&path.with_extension("json"), &json)?;
            Ok(Snapshot {
                id: id.clone(),
                path: path.clone(),
                meta,
            })
        };
        let taken = take().inspect_err(|_| {
            let _ = fs::remove_file(&path);
            let _ = fs::remove_dir_all(&blobs);
        })?;
        tracing::info!(
            ev = "db.snapshot.ok",
            kind = kind.as_str(),
            n_bytes = taken.meta.size,
            n_chunks = taken.meta.blob_chunks,
            "took a snapshot of the vault"
        );
        Ok(taken)
    }

    /// Take a snapshot of this vault into `<vault dir>/snapshots/`, stamped
    /// with `stamp`'s time and build.
    ///
    /// # Errors
    /// [`DbError::Snapshot`] for a vault in memory, which has no directory,
    /// or when the copy, a chunk or the sidecar cannot be written. Nothing
    /// half-written is listed.
    pub fn create_snapshot(
        &self,
        kind: SnapshotKind,
        stamp: MigrationStamp<'_>,
    ) -> Result<Snapshot, DbError> {
        let Some(vault) = &self.path else {
            return Err(DbError::Snapshot {
                source: std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "a vault in memory has no snapshots",
                ),
            });
        };
        Self::snapshot_conn(&self.conn, vault, kind, stamp).map_err(|source| {
            tracing::warn!(
                ev = "db.snapshot.failed",
                kind = kind.as_str(),
                cause = %source,
                "could not take a snapshot of the vault"
            );
            DbError::Snapshot { source }
        })
    }

    /// Every complete snapshot of the vault file `vault`, newest first. A
    /// snapshot whose sidecar is missing or unreadable, or whose file is
    /// gone, is not listed.
    #[must_use]
    pub fn list_snapshots(vault: &Path) -> Vec<Snapshot> {
        let dir = snapshots_dir(vault);
        let Ok(entries) = fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut found: Vec<Snapshot> = entries
            .flatten()
            .filter_map(|entry| {
                let sidecar = entry.path();
                if sidecar.extension()? != "json" {
                    return None;
                }
                let id = sidecar.file_stem()?.to_str()?.to_owned();
                let path = sidecar.with_extension("db");
                if !path.is_file() {
                    return None;
                }
                let meta: SnapshotMeta = serde_json::from_slice(&fs::read(&sidecar).ok()?).ok()?;
                Some(Snapshot { id, path, meta })
            })
            .collect();
        found.sort_by(|a, b| {
            b.meta
                .created_at_ms
                .cmp(&a.meta.created_at_ms)
                .then_with(|| b.id.cmp(&a.id))
        });
        found
    }

    /// The snapshot `id` of the vault file `vault`.
    ///
    /// # Errors
    /// [`DbError::NoSuchSnapshot`] when [`Self::list_snapshots`] does not
    /// list it.
    pub fn find_snapshot(vault: &Path, id: &str) -> Result<Snapshot, DbError> {
        Self::list_snapshots(vault)
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| DbError::NoSuchSnapshot { id: id.to_owned() })
    }

    /// Delete the snapshots of the vault file `vault` that `policy` does not
    /// keep at `now_ms` ([`retention::to_prune`]), and whatever a crash left
    /// half-written in `snapshots/`: a `.tmp`, or a file or chunk directory
    /// with no sidecar. Returns the ids of the snapshots deleted.
    ///
    /// Only `snapshots/` is touched. Best-effort: what cannot be deleted is
    /// logged and tried again next time. The caller holds the vault's lock,
    /// so no snapshot is being written meanwhile.
    pub fn prune_snapshots(
        vault: &Path,
        now_ms: u64,
        policy: &retention::RetentionPolicy,
    ) -> Vec<String> {
        let dir = snapshots_dir(vault);
        let listed = Self::list_snapshots(vault);
        let candidates: Vec<retention::Candidate<'_>> = listed
            .iter()
            .map(|s| retention::Candidate {
                id: &s.id,
                kind: s.meta.kind,
                created_at_ms: s.meta.created_at_ms,
            })
            .collect();
        let gone: Vec<String> = retention::to_prune(&candidates, now_ms, policy)
            .into_iter()
            .map(str::to_owned)
            .collect();
        let remove = |path: &Path| {
            let r = if path.is_dir() {
                fs::remove_dir_all(path)
            } else {
                remove_if_present(path)
            };
            if let Err(e) = r {
                tracing::warn!(
                    ev = "db.snapshot.prune_failed",
                    cause = %e,
                    "could not delete a pruned snapshot; the next prune retries"
                );
            }
        };
        for snap in listed.iter().filter(|s| gone.contains(&s.id)) {
            // The sidecar first: without it the rest is a leftover, which the
            // next prune clears if this one is cut short.
            remove(&snap.sidecar_path());
            remove(&snap.path);
            remove(&snap.blobs_dir());
        }
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name();
                let name = name.to_string_lossy();
                let orphan = name.ends_with(".tmp")
                    || ((name.ends_with(".db") || name.ends_with(".blobs"))
                        && !path.with_extension("json").exists());
                if orphan {
                    remove(&path);
                }
            }
        }
        if !gone.is_empty() {
            tracing::info!(
                ev = "db.snapshot.pruned",
                n_dropped = gone.len() as u64,
                "pruned snapshots retention no longer keeps"
            );
        }
        gone
    }

    /// Put the snapshot `id` in the place of the vault file `vault`, and
    /// return where the vault it replaces was moved, if there was one.
    ///
    /// The vault and its `-wal` are moved aside to `<vault>.replaced-<n>`, as
    /// [`Self::restore_backup`] moves them; the snapshot is copied into
    /// place, not moved, so it is still a snapshot afterwards; and the
    /// attachment chunks it kept are linked back into `blobs/` where they are
    /// missing. Nothing is deleted. The next open migrates the restored vault
    /// if it is behind.
    ///
    /// The caller holds the vault's lock and has no connection open on it.
    ///
    /// # Errors
    /// [`DbError::NoSuchSnapshot`] for an id that is not listed;
    /// [`DbError::Restore`] when a move or the copy fails, and what was moved
    /// keeps the name it was moved to.
    pub fn restore_snapshot(vault: &Path, id: &str) -> Result<Option<PathBuf>, DbError> {
        let snap = Self::find_snapshot(vault, id)?;
        Self::restore_backup(vault, &snap.path)
    }

    /// Open the database at `path` read-only, keyed by `vault_root`: what a
    /// snapshot is opened with.
    ///
    /// The file is opened `SQLITE_OPEN_READ_ONLY` and the connection runs
    /// under `PRAGMA query_only`, so nothing it is handed writes; no lock is
    /// taken, no migration runs on the file and nothing beside it is
    /// touched. A copy at an older `STORAGE_V` is copied to a temporary
    /// file, which is migrated and opened instead, and deleted when the
    /// handle is dropped.
    ///
    /// # Errors
    /// [`DbError::StorageVTooNew`] for a copy a newer build wrote, and
    /// [`DbError::StorageVPreBaseline`] for one older than the baseline;
    /// [`DbError::Sqlite`] for a file the key does not open.
    pub fn open_read_only(path: &Path, vault_root: &VaultRootKey) -> Result<Self, DbError> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        Self::apply_sqlcipher_key(&conn, vault_root)?;
        conn.execute_batch("PRAGMA query_only = 1; PRAGMA busy_timeout = 5000;")?;
        let db_v: u32 = conn.query_row("SELECT storage_v FROM schema_meta", [], |r| r.get(0))?;
        let binary_v = u32::from(STORAGE_V);
        if db_v > binary_v {
            return Err(DbError::StorageVTooNew { db_v, binary_v });
        }
        if db_v < BASELINE_STORAGE_V {
            return Err(DbError::StorageVPreBaseline {
                db_v,
                baseline_v: BASELINE_STORAGE_V,
            });
        }
        if db_v == binary_v {
            return Ok(Self {
                conn,
                temp_copy: None,
                path: Some(path.to_path_buf()),
                taken_backup: None,
                created: false,
            });
        }
        drop(conn);
        let temp = TempCopy(temp_copy_path(path));
        fs::copy(path, &temp.0).map_err(|source| DbError::Snapshot { source })?;
        let mut conn = Connection::open_with_flags(
            &temp.0,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        Self::apply_sqlcipher_key(&conn, vault_root)?;
        Self::apply_pragmas(&conn)?;
        // No file to copy beside: the temporary one is the copy.
        Self::ensure_schema(
            &mut conn,
            None,
            false,
            MigrationStamp::UNKNOWN,
            crate::db::PreMigrationCopy::Beside,
        )?;
        conn.execute_batch("PRAGMA query_only = 1;")?;
        tracing::info!(
            ev = "db.snapshot.migrated_copy",
            from_v = u64::from(db_v),
            to_v = u64::from(binary_v),
            "opened an older snapshot through a migrated temporary copy"
        );
        Ok(Self {
            conn,
            temp_copy: Some(temp),
            path: Some(path.to_path_buf()),
            taken_backup: None,
            created: false,
        })
    }

    /// Check the snapshot file at `path`, keyed by `vault_root`: SQLite's
    /// `quick_check`, then SQLCipher's `cipher_integrity_check` of every
    /// page's HMAC, then its SHA-256 against the sidecar beside it. Every
    /// check runs; each failure is one [`SnapshotProblem`]. The file is
    /// opened read-only and not changed.
    ///
    /// # Errors
    /// [`DbError::Snapshot`] when the file cannot be read at all.
    pub fn verify_snapshot(
        path: &Path,
        vault_root: &VaultRootKey,
    ) -> Result<SnapshotVerification, DbError> {
        let (sha256, size) = sha256_of(path).map_err(|source| DbError::Snapshot { source })?;
        let mut problems = Vec::new();
        match Self::check_pages(path, vault_root) {
            Ok(found) => problems.extend(found),
            Err(e) => problems.push(SnapshotProblem::Unreadable {
                detail: e.to_string(),
            }),
        }
        let sidecar: Option<SnapshotMeta> = fs::read(path.with_extension("json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        match sidecar {
            None => problems.push(SnapshotProblem::NoSidecar),
            Some(meta) if !meta.sha256.eq_ignore_ascii_case(&sha256) => {
                problems.push(SnapshotProblem::DigestMismatch {
                    expected: meta.sha256,
                    actual: sha256.clone(),
                });
            }
            Some(_) => {}
        }
        let ok = problems.is_empty();
        if ok {
            tracing::info!(
                ev = "db.snapshot.verified",
                n_bytes = size,
                "a snapshot verified"
            );
        } else {
            tracing::warn!(
                ev = "db.snapshot.verify_failed",
                "a snapshot failed verification"
            );
        }
        Ok(SnapshotVerification {
            sha256,
            size,
            problems,
        })
    }

    /// `quick_check` and `cipher_integrity_check` over the file at `path`.
    fn check_pages(
        path: &Path,
        vault_root: &VaultRootKey,
    ) -> Result<Vec<SnapshotProblem>, DbError> {
        /// The first findings say what is wrong; the rest only lengthen it.
        const REPORTED: usize = 5;
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        Self::apply_sqlcipher_key(&conn, vault_root)?;
        conn.execute_batch("PRAGMA query_only = 1;")?;
        // A first read: a wrong key fails here, before any check claims
        // damage it did not find.
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
            r.get::<_, i64>(0)
        })?;
        let mut problems = Vec::new();
        match Self::quick_check(&conn, true) {
            Ok(()) => {}
            Err(DbError::IntegrityCheckFailed { detail }) => {
                problems.push(SnapshotProblem::IntegrityCheck { detail });
            }
            Err(e) => problems.push(SnapshotProblem::IntegrityCheck {
                detail: e.to_string(),
            }),
        }
        let pages = conn
            .prepare("PRAGMA cipher_integrity_check")
            .and_then(|mut stmt| {
                stmt.query_map([], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            });
        match pages {
            Ok(lines) if lines.is_empty() => {}
            Ok(lines) => problems.push(SnapshotProblem::DamagedPages {
                detail: lines
                    .iter()
                    .take(REPORTED)
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join("; "),
            }),
            Err(e) => problems.push(SnapshotProblem::DamagedPages {
                detail: e.to_string(),
            }),
        }
        Ok(problems)
    }
}

#[cfg(test)]
mod tests;
