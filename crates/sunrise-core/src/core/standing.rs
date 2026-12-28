//! The vault's side of telling a relay which devices are revoked
//! ([`crate::relay_standing`], ADR-0086 §6).

use rusqlite::{params, OptionalExtension};

use super::{Core, CoreError};
use crate::engine::Standings;
use crate::relay_intents::queue_relay_reinstatement;

impl Core {
    /// [`crate::engine::Engine::standings`].
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn standings(&self) -> Result<Standings, CoreError> {
        Ok(self.engine.standings(&self.db.lock())?)
    }

    /// [`crate::engine::Engine::signing_key_of`].
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn signing_key_of(&self, device: &[u8; 16]) -> Result<Option<[u8; 32]>, CoreError> {
        Ok(self.engine.signing_key_of(&self.db.lock(), device)?)
    }

    /// The key this device signs with.
    pub(crate) fn own_signing_key(&self) -> [u8; 32] {
        self.engine.keychain().device_signing_pub()
    }

    /// Queue the reinstatement of `device` once more: the relay had accepted it
    /// and forgot. Returns whether it was, which it is not where one is queued,
    /// or was refused, already.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn queue_reinstatement_again(&self, device: &[u8; 16]) -> Result<bool, CoreError> {
        let now_ms = self.now_ms();
        let db = self.db.lock();
        let queued = db
            .conn()
            .query_row(
                "SELECT 1 FROM relay_reinstatement_intents WHERE device_id = ?",
                params![&device[..]],
                |_| Ok(()),
            )
            .optional()?;
        if queued.is_some() {
            return Ok(false);
        }
        queue_relay_reinstatement(db.conn(), device, now_ms)?;
        Ok(true)
    }
}
