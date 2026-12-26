//! Routine generation after a sync (`docs/08-features/recurrence-engine.md`
//! §Generation timing).

use super::{published, Core};
use crate::commands::Command;
use std::sync::atomic::Ordering;
use sunrise_storage::Db;

impl Core {
    /// Generate from the routines as they are now merged: once a session has
    /// caught up, and again whenever a routine op arrives after that. A pass
    /// that wrote nothing is no change, and is not announced as one.
    ///
    /// Best effort, as a tick of the timer is: a vault that may not write
    /// tasks, or that failed to, generates at the next chance.
    pub(crate) fn generate_after_sync(&self, caught_up: bool) {
        let moved = self.routines_moved.swap(false, Ordering::Relaxed);
        if !(caught_up || moved) || self.ensure_open().is_err() || self.ensure_writable().is_err() {
            return;
        }
        let now_ms = self.cfg.clock.now_ms();
        let cmd = Command::MaterializeRoutines { now_ms };
        let mut db = self.db.lock();
        let logged = |db: &Db| {
            db.conn()
                .query_row("SELECT MAX(rowid) FROM ops", [], |r| {
                    r.get::<_, Option<i64>>(0)
                })
                .ok()
                .flatten()
        };
        let before = logged(&db);
        let Ok(res) = self.engine.apply(&mut db, cmd.clone()) else {
            return;
        };
        let wrote = logged(&db) != before;
        drop(db);
        if wrote {
            for event in published::published(&cmd, &res) {
                let _ = self.changes_tx.send(event);
            }
            self.sync_shared.poke_submit();
        }
    }
}
