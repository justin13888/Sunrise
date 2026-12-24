//! What a restore replaced, for the open after it (ADR-0079).
//!
//! A restore puts an older copy in the vault's place, so the ops this device
//! signed since are in the file it moved aside and in no other log here. The
//! restore cannot read that file: it runs with no key. It names it in
//! `<vault>.replaced-by-restore` instead, and the next open, which has the
//! key, takes from it what it needs and deletes the note. The replaced file
//! itself is never written and never deleted.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension as _};
use sunrise_crypto::keys::VaultRootKey;

use super::{parent_of, sibling, sync_parent};
use crate::db::{Db, DbError};

/// The note's name after the vault's.
const NOTE: &str = ".replaced-by-restore";

/// Before the move, and after it: one line each, `<state> <file name>`.
const MOVING: &str = "moving";
const MOVED: &str = "moved";

/// Record that the vault at `vault` is about to move to `aside`.
pub(super) fn note_moving(vault: &Path, aside: &Path) -> std::io::Result<()> {
    append(vault, MOVING, aside)
}

/// Record that it has.
pub(super) fn note_moved(vault: &Path, aside: &Path) -> std::io::Result<()> {
    append(vault, MOVED, aside)
}

fn append(vault: &Path, state: &str, aside: &Path) -> std::io::Result<()> {
    let name = aside
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| std::io::Error::other("the vault's name is not UTF-8"))?;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(sibling(vault, NOTE))?;
    writeln!(file, "{state} {name}")?;
    file.sync_all()?;
    sync_parent(vault)
}

impl Db {
    /// The files restores have moved aside from `vault` since an open last
    /// took account of them, oldest first. A named file may be gone: someone
    /// deleted it, and what it held is unknown. One whose move a crash cut
    /// short before it began is not listed: the vault never left.
    ///
    /// # Errors
    /// The note exists and cannot be read.
    pub fn replaced_by_restore(vault: &Path) -> std::io::Result<Vec<PathBuf>> {
        let note = match fs::read_to_string(sibling(vault, NOTE)) {
            Ok(note) => note,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut found: Vec<PathBuf> = Vec::new();
        for line in note.lines() {
            let Some((state, name)) = line.split_once(' ') else {
                continue;
            };
            // A name, never a path: nothing outside the directory is opened.
            if Path::new(name).file_name().and_then(|n| n.to_str()) != Some(name) {
                continue;
            }
            let path = parent_of(vault).join(name);
            if (state == MOVED || path.exists()) && !found.contains(&path) {
                found.push(path);
            }
        }
        Ok(found)
    }

    /// Forget what restores replaced: an open has taken account of it.
    ///
    /// # Errors
    /// The note exists and cannot be deleted.
    pub fn forget_replaced(vault: &Path) -> std::io::Result<()> {
        match fs::remove_file(sibling(vault, NOTE)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// One op of a replaced file's log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacedOp {
    /// Its position: the stream, the device that signed it, its `seq`.
    pub stream_id: [u8; 16],
    /// See [`Self::stream_id`].
    pub device_id: [u8; 16],
    /// See [`Self::stream_id`].
    pub seq: u64,
    /// The sealed envelope, verbatim.
    pub envelope: Vec<u8>,
    /// When it was queued for the relay, if the relay never acknowledged it.
    pub unacked_since_ms: Option<u64>,
}

/// A replaced vault file, read-only.
///
/// Read raw rather than through [`Db::open_read_only`]: the file may be at a
/// newer `STORAGE_V` than this build (a restore is how someone goes back to
/// an older build) or at an older one with a `-wal` beside it, and the tables
/// read here have kept their shape since the baseline.
#[derive(Debug)]
pub struct ReplacedVault {
    conn: Connection,
}

impl ReplacedVault {
    /// Open the replaced file at `path`.
    ///
    /// # Errors
    /// [`DbError::Sqlite`] when it is missing, damaged, or not this vault's.
    pub fn open(path: &Path, vault_root: &VaultRootKey) -> Result<Self, DbError> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        Db::apply_sqlcipher_key(&conn, vault_root)?;
        conn.execute_batch("PRAGMA query_only = 1; PRAGMA busy_timeout = 5000;")?;
        conn.query_row("SELECT COUNT(*) FROM schema_meta", [], |_| Ok(()))?;
        Ok(Self { conn })
    }

    /// Whether any op left this vault or reached it: only then can another
    /// replica, or the relay, hold a position this device signed.
    ///
    /// # Errors
    /// A page that cannot be read.
    pub fn ever_synced(&self, me: &[u8; 16]) -> Result<bool, DbError> {
        ever_synced(&self.conn, me)
    }

    /// The highest `seq` device `me` used in each stream. An empty stream id
    /// is a floor for every stream, which an earlier restore may have left.
    ///
    /// # Errors
    /// A page that cannot be read.
    pub fn own_seqs(&self, me: &[u8; 16]) -> Result<Vec<(Vec<u8>, u64)>, DbError> {
        let mut out = Vec::new();
        for (table, sql) in [
            (
                "ops",
                "SELECT stream_id, MAX(seq) FROM ops WHERE device_id = ?1 GROUP BY stream_id",
            ),
            // What compaction deleted from `ops` (0035).
            (
                "compaction_floor",
                "SELECT stream_id, seq FROM compaction_floor WHERE device_id = ?1",
            ),
            // What an earlier restore already knew (0062).
            (
                "own_seq_floor",
                "SELECT stream_id, seq FROM own_seq_floor WHERE ?1 IS NOT NULL",
            ),
        ] {
            if !self.has_table(table)? {
                continue;
            }
            let mut stmt = self.conn.prepare(sql)?;
            let mut rows = stmt.query([&me[..]])?;
            while let Some(row) = rows.next()? {
                out.push((
                    row.get(0)?,
                    u64::try_from(row.get::<_, i64>(1)?).unwrap_or(0),
                ));
            }
        }
        Ok(out)
    }

    /// Every op the file holds, in the order it logged them, then those it
    /// was keeping until their key arrived. `each` returns `false` to stop.
    ///
    /// # Errors
    /// A page that cannot be read; `each` has been handed every op before it.
    pub fn for_each_op(&self, mut each: impl FnMut(ReplacedOp) -> bool) -> Result<(), DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT o.stream_id, o.device_id, o.seq, o.envelope, b.enqueued_at_ms
             FROM ops o LEFT JOIN outbox b ON b.op_id = o.op_id AND b.acked_at_ms IS NULL
             ORDER BY o.rowid",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let (Ok(stream_id), Ok(device_id)) = (
                row.get::<_, Vec<u8>>(0)?.try_into(),
                row.get::<_, Vec<u8>>(1)?.try_into(),
            ) else {
                continue;
            };
            let more = each(ReplacedOp {
                stream_id,
                device_id,
                seq: u64::try_from(row.get::<_, i64>(2)?).unwrap_or(0),
                envelope: row.get(3)?,
                unacked_since_ms: row
                    .get::<_, Option<i64>>(4)?
                    .map(|ms| u64::try_from(ms).unwrap_or(0)),
            });
            if !more {
                break;
            }
        }
        Ok(())
    }

    /// Whether the file has a table `name`: an older one lacks later ones.
    fn has_table(&self, name: &str) -> Result<bool, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [name],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    /// Queue in `tx` every attachment upload this file still had queued: the
    /// bytes are in `blobs/`, which a restore leaves alone, and nothing but
    /// this row sends them. Attempts start again from none.
    ///
    /// # Errors
    /// A row that cannot be read or written.
    pub fn copy_pending_uploads(&self, tx: &rusqlite::Transaction<'_>) -> Result<(), DbError> {
        if !self.has_table("blob_uploads")? {
            return Ok(());
        }
        let mut stmt = self.conn.prepare(
            "SELECT blob_id, stream_id, chunk_count, size_bytes, ciphertext_hash, created_at_ms
             FROM blob_uploads",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            tx.execute(
                "INSERT OR IGNORE INTO blob_uploads
                   (blob_id, stream_id, chunk_count, size_bytes, ciphertext_hash, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    row.get::<_, Vec<u8>>(0)?,
                    row.get::<_, Vec<u8>>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, Vec<u8>>(4)?,
                    row.get::<_, i64>(5)?,
                ],
            )?;
        }
        Ok(())
    }
}

/// See [`ReplacedVault::ever_synced`].
///
/// # Errors
/// A page that cannot be read.
pub fn ever_synced(conn: &Connection, me: &[u8; 16]) -> Result<bool, DbError> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM outbox WHERE acked_at_ms IS NOT NULL)
             OR EXISTS (SELECT 1 FROM ops
                        WHERE received_from IS NOT NULL AND received_from <> ?1)",
        [&me[..]],
        |r| r.get(0),
    )?)
}
