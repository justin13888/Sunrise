//! The data dir's lock file: one serving relay per SQLite database.
//!
//! The relay's live fan-out is per process, so two relays on one `sunrise.db`
//! would each accept writes the other's streams never hear about, and SQLite's
//! own locking only keeps them from corrupting the file, not from diverging.
//! On Kubernetes the case is real: a `ReadWriteOnce` volume can be mounted by
//! two pods scheduled on the same node.
//!
//! [`DataDirLock`] takes an exclusive advisory lock (`flock` on Unix,
//! `LockFileEx` on Windows) on `sunrise.lock` beside the database, and holds it
//! for the life of the process. The operating system releases it when the
//! process exits however it exits, so a crashed relay never leaves a stale lock
//! behind, and the file itself is left in place: deleting it on exit would let
//! a third process lock a new file while a second still holds the old one.
//!
//! Only a serving relay and `admin rekey` take it. The other `admin` commands
//! are designed to run beside a running relay (`crate::admin` says why), so
//! they neither take nor test it.

use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

use crate::config::{ServerConfig, StorageBackend};

/// The lock file's name, in the directory that holds `sunrise.db`.
pub const LOCK_FILE: &str = "sunrise.lock";

/// Why [`DataDirLock::acquire`] did not take the lock.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    /// Another process holds it: a relay, or an `admin rekey`.
    #[error(
        "{} is held by another process: another relay (or an admin rekey) is using this \
         data_dir; stop it first, and give each relay a data_dir of its own",
        path.display()
    )]
    Held {
        /// The lock file.
        path: PathBuf,
    },
    /// The lock file could not be opened or locked.
    #[error("lock {}: {cause}", path.display())]
    Io {
        /// The lock file.
        path: PathBuf,
        /// The operating system's reason.
        cause: String,
    },
}

/// The exclusive lock on a data dir, released when this is dropped.
#[derive(Debug)]
pub struct DataDirLock {
    /// Held open: closing it releases the lock.
    _file: File,
}

impl DataDirLock {
    /// Take the lock on `dir`, creating [`LOCK_FILE`] there if it is absent.
    /// Never waits: a lock another process holds is [`LockError::Held`] at
    /// once.
    ///
    /// # Errors
    /// [`LockError::Held`] while another process holds it, and
    /// [`LockError::Io`] when the file cannot be opened or locked: `dir`
    /// missing or read-only, say.
    pub fn acquire(dir: &Path) -> Result<Self, LockError> {
        let path = dir.join(LOCK_FILE);
        let io = |e: std::io::Error| LockError::Io {
            path: path.clone(),
            cause: e.to_string(),
        };
        // Never truncated: the file carries nothing, and the lock is on the
        // open file, not its contents.
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(io)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(TryLockError::WouldBlock) => Err(LockError::Held { path }),
            Err(TryLockError::Error(e)) => Err(io(e)),
        }
    }

    /// The lock a relay on `config` must hold: the directory of its SQLite
    /// file. `None` where there is nothing on disk to share — an in-memory
    /// store — or the database is Postgres, whose nodes share it by design
    /// (ADR-0062).
    ///
    /// # Errors
    /// As [`DataDirLock::acquire`].
    pub fn for_config(config: &ServerConfig) -> Result<Option<Self>, LockError> {
        if config.backend.kind != StorageBackend::Sqlite {
            return Ok(None);
        }
        let Some(db) = config.sqlite_path.as_deref() else {
            return Ok(None);
        };
        let dir = db
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        Self::acquire(dir).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A second taker is refused while the first holds the lock, and admitted
    /// once it is dropped. Each `acquire` opens its own file description, so
    /// this is the same conflict two processes see.
    #[test]
    fn a_held_lock_refuses_a_second_taker_until_released() {
        let dir = tempfile::tempdir().unwrap();
        let first = DataDirLock::acquire(dir.path()).unwrap();
        assert!(dir.path().join(LOCK_FILE).is_file());

        let refused = DataDirLock::acquire(dir.path());
        assert!(
            matches!(&refused, Err(LockError::Held { path }) if path == &dir.path().join(LOCK_FILE)),
            "{refused:?}"
        );
        let message = refused.unwrap_err().to_string();
        assert!(message.contains("another relay"), "{message}");

        drop(first);
        let _again = DataDirLock::acquire(dir.path()).unwrap();
        assert!(
            dir.path().join(LOCK_FILE).is_file(),
            "the file stays; only the lock comes and goes"
        );
    }

    #[test]
    fn a_missing_directory_is_an_io_error_not_a_held_lock() {
        let dir = tempfile::tempdir().unwrap();
        let refused = DataDirLock::acquire(&dir.path().join("absent"));
        assert!(matches!(refused, Err(LockError::Io { .. })), "{refused:?}");
    }

    /// Only a file-backed SQLite store is locked, in the directory of its
    /// database file.
    #[test]
    fn only_a_file_backed_sqlite_store_is_locked() {
        assert!(DataDirLock::for_config(&ServerConfig::default())
            .unwrap()
            .is_none());

        let dir = tempfile::tempdir().unwrap();
        let sqlite = ServerConfig {
            sqlite_path: Some(dir.path().join("sunrise.db")),
            ..ServerConfig::default()
        };
        let held = DataDirLock::for_config(&sqlite).unwrap();
        assert!(held.is_some());
        assert!(matches!(
            DataDirLock::for_config(&sqlite),
            Err(LockError::Held { .. })
        ));

        let mut postgres = sqlite.clone();
        postgres.backend.kind = StorageBackend::Postgres;
        assert!(DataDirLock::for_config(&postgres).unwrap().is_none());
    }
}
