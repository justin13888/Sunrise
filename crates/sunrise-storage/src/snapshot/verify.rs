//! Checking a snapshot: SQLite's `quick_check`, SQLCipher's page HMACs and
//! the sidecar's SHA-256, each failure one [`SnapshotProblem`]
//! (`docs/04-storage/snapshots.md`).

use std::fs;
use std::path::Path;

use rusqlite::{Connection, OpenFlags};
use sunrise_crypto::keys::VaultRootKey;

use super::{sha256_of, SnapshotMeta, SnapshotProblem, SnapshotVerification};
use crate::db::{Db, DbError};

impl Db {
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
