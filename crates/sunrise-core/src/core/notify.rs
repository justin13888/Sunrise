//! The catalog's reads (`crate::alerts`): what a deadline reminder, a
//! security alert and the sync-stalled notice are planned from.

use super::{Core, CoreError};
use crate::alerts::{DeadlineCandidate, SecurityEvent, SharedChange};
use std::collections::BTreeMap;
use sunrise_domain::{Snooze, SnoozeKey};

impl Core {
    /// Every open task with a hard deadline (`docs/08-features/notifications.md`
    /// #2). Timed and dated alike: the client layer resolves each in the
    /// reader's zone.
    ///
    /// # Errors
    ///
    /// [`CoreError::Closed`] after close, or the failed read.
    pub fn deadline_candidates(&self) -> Result<Vec<DeadlineCandidate>, CoreError> {
        self.ensure_open()?;
        let db = self.db.lock();
        Ok(self.engine.deadline_candidates(&db)?)
    }

    /// The notifications snoozed on any of the account's devices, by the
    /// notification each is for.
    ///
    /// # Errors
    ///
    /// [`CoreError::Closed`] after close, or the failed read.
    pub fn snoozes(&self) -> Result<BTreeMap<SnoozeKey, Snooze>, CoreError> {
        self.ensure_open()?;
        let db = self.db.lock();
        Ok(self.engine.snoozes(&db)?)
    }

    /// The tasks a peer completed or edited in the streams shared with this
    /// account, of what reached this device after `after_ms` (#17), each
    /// once, oldest first. What the owner wrote before the share was accepted
    /// is its history and not news, and so is a task the owner just made.
    ///
    /// # Errors
    ///
    /// [`CoreError::Closed`] after close, or the failed read.
    pub fn shared_changes(&self, after_ms: u64) -> Result<Vec<SharedChange>, CoreError> {
        let mut out = Vec::new();
        for share in self.accepted_streams()? {
            let of = (share.granter_identity_id, share.stream_id);
            let changed = self.shared_edits(of, after_ms)?;
            if changed.is_empty() {
                continue;
            }
            for task in self.shared_stream_tasks(share.granter_identity_id, share.stream_id)? {
                if let Some(&received_ms) = changed.get(task.id.bytes()) {
                    out.push(SharedChange {
                        stream_id: share.stream_id,
                        stream: share.name.clone(),
                        task: task.id,
                        title: task.title,
                        done: task.state.effective() == sunrise_domain::TaskState::Done,
                        received_ms,
                    });
                }
            }
        }
        out.sort_by_key(|c| (c.received_ms, c.task));
        Ok(out)
    }

    /// The security events this replica holds from after this device joined
    /// (#13–#15): devices joining, devices revoked, rotations that retired
    /// the recovery code. Derived from the rows each op left, so it is the
    /// same on every read and survives a restart.
    ///
    /// # Errors
    ///
    /// [`CoreError::Closed`] after close, or the failed read.
    pub fn security_events(&self) -> Result<Vec<SecurityEvent>, CoreError> {
        self.ensure_open()?;
        let db = self.db.lock();
        Ok(self.engine.security_events(&db)?)
    }

    /// Whether this replica believes this device was removed from the
    /// account. False again once the removal is withdrawn and that has
    /// synced here, so it is read on every plan and never remembered.
    ///
    /// # Errors
    ///
    /// [`CoreError::Closed`] after close, or the failed read.
    pub fn this_device_removed(&self) -> Result<bool, CoreError> {
        self.ensure_open()?;
        let db = self.db.lock();
        Ok(self.engine.this_device_removed(&db)?)
    }

    /// When the oldest op the relay has not acknowledged was queued, epoch
    /// ms, or `None` when nothing waits (#12).
    ///
    /// # Errors
    ///
    /// [`CoreError::Closed`] after close, or the failed read.
    pub fn oldest_unacked_ms(&self) -> Result<Option<u64>, CoreError> {
        self.ensure_open()?;
        let db = self.db.lock();
        Ok(self.engine.oldest_unacked_ms(&db)?)
    }
}
