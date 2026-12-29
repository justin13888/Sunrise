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
use sunrise_cbor::envelope_header::decode_envelope_header;
use sunrise_crypto::keys::VaultRootKey;

use super::{parent_of, sibling, sync_parent, NO_FILESYSTEM, WAL};
use crate::db::{Db, DbError};

/// The note's name after the vault's.
const NOTE: &str = ".replaced-by-restore";

/// Before the move, and after it: one line each, `<state> <file name>`.
const MOVING: &str = "moving";
const MOVED: &str = "moved";

/// The name noted, after the vault's, when a restore found no vault to move.
/// [`Db::move_vault_aside`] never gives a file this name, so it stays one
/// that cannot be read, and what the lost vault held stays unknown.
const NOT_FOUND: &str = ".replaced-not-found";

/// Record that the vault at `vault` is about to move to `aside`.
pub(super) fn note_moving(vault: &Path, aside: &Path) -> std::io::Result<()> {
    append(vault, MOVING, aside)
}

/// Record that it has.
pub(super) fn note_moved(vault: &Path, aside: &Path) -> std::io::Result<()> {
    append(vault, MOVED, aside)
}

/// Record that there was no vault at `vault` to move.
pub(super) fn note_not_found(vault: &Path) -> std::io::Result<()> {
    append(vault, MOVED, &sibling(vault, NOT_FOUND))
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
    /// took account of them, oldest first. A named file may be missing, and
    /// what it held is then unknown: someone deleted it, the restore found no
    /// vault to move, or a crash came between moving its `-wal` and moving
    /// it. One whose move a crash cut short before it began is not listed:
    /// the vault never left.
    ///
    /// Always empty on the web, where nothing is restored and no note is
    /// written (`NO_FILESYSTEM`).
    ///
    /// # Errors
    /// The note exists and cannot be read.
    pub fn replaced_by_restore(vault: &Path) -> std::io::Result<Vec<PathBuf>> {
        if NO_FILESYSTEM {
            return Ok(Vec::new());
        }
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
            // The `-wal` moves first, so one that is there began the move.
            let started = state == MOVED || path.exists() || sibling(&path, WAL).exists();
            if started && !found.contains(&path) {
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

/// One Stream key of a replaced file, still wrapped under the vault root the
/// two files share: a `stream_keys` row, and the `stream_key_holders` rows
/// that say who else has the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacedKey {
    /// The Stream the key opens.
    pub stream_id: [u8; 16],
    /// Its epoch.
    pub epoch: u32,
    /// Which of the keys minted at that epoch it is.
    pub key_id: Vec<u8>,
    /// The wrapped key, verbatim.
    pub wrapped: Vec<u8>,
    /// How the device came by it, verbatim.
    pub source: String,
    /// When it did.
    pub created_at_ms: i64,
    /// Every device said to hold it, with the device that said so.
    pub holders: Vec<(Vec<u8>, Vec<u8>)>,
    /// Who made it, who said so, and the `seq` from which that device's word on
    /// its holders is complete, as `stream_key_origins` has them. None in an
    /// older file.
    pub origins: Vec<(Vec<u8>, Vec<u8>, u64)>,
    /// The revocations it is said to come after, as `stream_key_revocations` has
    /// them. None in an older file.
    pub revocations: Vec<ReplacedRevocation>,
    /// The account identity it is said to go with, after the device that said so,
    /// as `stream_key_identities` has them. None in an older file.
    pub identities: Vec<(Vec<u8>, Vec<u8>)>,
}

/// One row of `stream_key_revocations`, but for the key it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacedRevocation {
    /// Who said so.
    pub named_by: Vec<u8>,
    /// The device that was cut off.
    pub device_id: Vec<u8>,
    /// The device that revoked it.
    pub revoked_by: Vec<u8>,
    /// Whether the account identity signed the revocation.
    pub by_identity: bool,
    /// The revocation's own HLC.
    pub op_hlc: (i64, i64),
}

/// A replaced vault file, read-only.
///
/// Read raw rather than through [`Db::open_read_only`]: the file may be at a
/// newer `STORAGE_V` than this build (a restore is how someone goes back to
/// an older build) or at an older one with a `-wal` beside it. The tables
/// read here have kept their shape since migration 0017.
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
        if self.for_each_logged_op(&mut each)? {
            self.for_each_deferred_op(&mut each)?;
        }
        Ok(())
    }

    /// The ops of `ops`. `false` when `each` stopped.
    fn for_each_logged_op(
        &self,
        each: &mut impl FnMut(ReplacedOp) -> bool,
    ) -> Result<bool, DbError> {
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
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The ops of `deferred_ops`: they reached this device before the key that
    /// opens them, so they are in no log here. The table keeps no position, so
    /// it is read from the envelope; one that has none is passed over.
    fn for_each_deferred_op(
        &self,
        each: &mut impl FnMut(ReplacedOp) -> bool,
    ) -> Result<(), DbError> {
        if !self.has_table("deferred_ops")? {
            return Ok(());
        }
        let mut stmt = self
            .conn
            .prepare("SELECT envelope FROM deferred_ops ORDER BY received_at_ms, op_id")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let envelope: Vec<u8> = row.get(0)?;
            let Ok(header) = decode_envelope_header(&envelope) else {
                continue;
            };
            let more = each(ReplacedOp {
                stream_id: header.stream_id,
                device_id: header.device_id,
                seq: header.seq,
                envelope,
                unacked_since_ms: None,
            });
            if !more {
                break;
            }
        }
        Ok(())
    }

    /// Every Stream key the file holds. A file from before keys were stored
    /// one by one (0017) has none to give: its keys are derived.
    ///
    /// # Errors
    /// A page that cannot be read; `each` has been handed every key before it.
    pub fn for_each_stream_key(&self, mut each: impl FnMut(ReplacedKey)) -> Result<(), DbError> {
        // 0017 added `deferred_ops` and gave `stream_keys` its `key_id`.
        if !self.has_table("deferred_ops")? {
            return Ok(());
        }
        // An older file is read as 0068 reads one.
        let mut holders_of = if self.has_table("stream_key_holders")? {
            Some(self.conn.prepare(
                "SELECT holder_device_id, named_by FROM stream_key_holders
                 WHERE stream_id = ?1 AND epoch = ?2 AND key_id = ?3",
            )?)
        } else if self.has_table("stream_key_senders")? {
            Some(self.conn.prepare(
                "SELECT sender_device_id, sender_device_id FROM stream_key_senders
                 WHERE stream_id = ?1 AND epoch = ?2 AND key_id = ?3
                 UNION
                 SELECT recipient, x'' FROM key_envelope_recipients
                 WHERE stream_id = ?1 AND epoch = ?2
                   AND recipient NOT IN (SELECT device_id FROM local_identity)",
            )?)
        } else {
            None
        };
        let mut origins_of = if self.has_table("stream_key_origins")? {
            Some(self.conn.prepare(
                "SELECT made_by, named_by, known_from_seq FROM stream_key_origins
                 WHERE stream_id = ?1 AND epoch = ?2 AND key_id = ?3",
            )?)
        } else {
            None
        };
        let mut revocations_of = if self.has_table("stream_key_revocations")? {
            Some(self.conn.prepare(
                "SELECT named_by, device_id, revoked_by, op_hlc_ms, op_hlc_logical,
                        by_identity
                 FROM stream_key_revocations
                 WHERE stream_id = ?1 AND epoch = ?2 AND key_id = ?3",
            )?)
        } else {
            None
        };
        let mut identities_of = if self.has_table("stream_key_identities")? {
            Some(self.conn.prepare(
                "SELECT named_by, identity_id FROM stream_key_identities
                 WHERE stream_id = ?1 AND epoch = ?2 AND key_id = ?3",
            )?)
        } else {
            None
        };
        let mut stmt = self.conn.prepare(
            "SELECT stream_id, epoch, key_id, wrapped, source, created_at_ms
             FROM stream_keys ORDER BY rowid",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let (Ok(stream_id), Ok(epoch)) = (
                <[u8; 16]>::try_from(row.get::<_, Vec<u8>>(0)?),
                u32::try_from(row.get::<_, i64>(1)?),
            ) else {
                continue;
            };
            let key_id: Vec<u8> = row.get(2)?;
            let key = (&stream_id, epoch, &key_id[..]);
            let holders = said_of(&mut holders_of, key, |r| Ok((r.get(0)?, r.get(1)?)))?;
            let origins = said_of(&mut origins_of, key, |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
            let revocations = said_of(&mut revocations_of, key, |r| {
                Ok(ReplacedRevocation {
                    named_by: r.get(0)?,
                    device_id: r.get(1)?,
                    revoked_by: r.get(2)?,
                    op_hlc: (r.get(3)?, r.get(4)?),
                    by_identity: r.get(5)?,
                })
            })?;
            let identities = said_of(&mut identities_of, key, |r| Ok((r.get(0)?, r.get(1)?)))?;
            each(ReplacedKey {
                stream_id,
                epoch,
                key_id,
                wrapped: row.get(3)?,
                source: row.get(4)?,
                created_at_ms: row.get(5)?,
                holders,
                origins,
                revocations,
                identities,
            });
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

/// The rows `stmt` has for the key `(stream_id, epoch, key_id)`. None where the file
/// lacks the table.
fn said_of<T>(
    stmt: &mut Option<rusqlite::Statement<'_>>,
    (stream_id, epoch, key_id): (&[u8; 16], u32, &[u8]),
    read: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    let Some(stmt) = stmt else {
        return Ok(Vec::new());
    };
    let rows = stmt.query_map(rusqlite::params![&stream_id[..], epoch, key_id], read)?;
    rows.collect()
}
