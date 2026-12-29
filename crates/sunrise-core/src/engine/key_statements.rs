//! What the envelopes in the log say of their keys, read again after an upgrade
//! (issue #1600, ADR-0041 §Decision 4).
//!
//! A build before migration 0069 stores an envelope whole, takes the key and ignores
//! the revocations and the account identity it names. The key would then be passed on
//! as one nobody said anything of. So the first open after that migration reads both
//! out of every envelope the log still has.

use sunrise_storage::Db;

use super::{Engine, EngineError, META_STREAM};
use crate::inner_op::InnerOp;

impl Engine {
    /// Record what every `key_envelope` of another device in the log names, once for
    /// each vault. Returns how many it read, or `None` where that was done before.
    ///
    /// An envelope this device cannot open yet is parked or deferred, and is recorded
    /// when it is applied.
    ///
    /// # Errors
    /// Storage failures, with nothing recorded, so that the next open tries again.
    pub(crate) fn read_key_statements(&self, db: &mut Db) -> Result<Option<usize>, EngineError> {
        let done: bool = db.conn().query_row(
            "SELECT EXISTS (SELECT 1 FROM stream_key_statements_read)",
            [],
            |r| r.get(0),
        )?;
        if done {
            return Ok(None);
        }
        let signers = self.device_signing_keys(db.conn())?;
        let me = self.keychain.device_id();
        let read = db.with_tx(|tx| {
            let mut stmt = tx.prepare(
                "SELECT envelope FROM ops
                 WHERE stream_id = ?1 AND inner_kind = 'key.envelope' AND device_id != ?2",
            )?;
            let mut rows = stmt.query([&META_STREAM[..], &me[..]])?;
            let mut read = 0;
            while let Some(row) = rows.next()? {
                let envelope: Vec<u8> = row.get(0)?;
                let Ok(env) = sunrise_crypto::decode_envelope(&envelope) else {
                    continue;
                };
                if let Some(InnerOp::KeyEnvelope(p)) = self.open_logged_op(&signers, &envelope) {
                    self.keychain.record_what_it_names(tx, &p, &env.device_id)?;
                    read += 1;
                }
            }
            tx.execute("INSERT INTO stream_key_statements_read (id) VALUES (1)", [])?;
            Ok(read)
        })?;
        Ok(Some(read))
    }
}
