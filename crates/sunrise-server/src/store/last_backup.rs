//! When `admin backup` last succeeded.
//!
//! The command is a process of its own that exits when it is done, so nothing
//! of it is left to scrape. It leaves this one row in the database it copied,
//! and the running relay reads it back at each scrape.

use rusqlite::params;
use serde::Serialize;

use super::{Store, StoreError};

/// Migration 0011, and therefore frozen: change this table by a new
/// migration, never an edit here.
///
/// One row: only the newest success is a question anyone asks.
pub(super) const SCHEMA: &str = r"
CREATE TABLE IF NOT EXISTS last_backup (
    only           INTEGER PRIMARY KEY CHECK (only = 1),
    finished_at_ms INTEGER NOT NULL,
    duration_ms    INTEGER NOT NULL
);";

/// The last backup that finished whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct LastBackup {
    /// When it finished, ms since the epoch.
    pub finished_at_ms: u64,
    /// How long it took.
    pub duration_ms: u64,
}

fn signed(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

impl Store {
    /// Record a backup that finished whole, over the one before it.
    ///
    /// # Errors
    /// The database refused the write.
    pub fn record_backup(&self, backup: &LastBackup) -> Result<(), StoreError> {
        let conn = self.tx("store.record_backup");
        conn.execute(
            "INSERT INTO last_backup (only, finished_at_ms, duration_ms) VALUES (1, ?1, ?2)
             ON CONFLICT (only) DO UPDATE SET
                 finished_at_ms = excluded.finished_at_ms,
                 duration_ms = excluded.duration_ms",
            params![signed(backup.finished_at_ms), signed(backup.duration_ms)],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_backup_replaces_the_last() {
        let store = Store::open(None).unwrap();
        assert_eq!(store.stats().unwrap().last_backup, None);
        for (finished_at_ms, duration_ms) in [(1_000, 10), (2_000, 20)] {
            let backup = LastBackup {
                finished_at_ms,
                duration_ms,
            };
            store.record_backup(&backup).unwrap();
            assert_eq!(store.stats().unwrap().last_backup, Some(backup));
        }
    }
}
