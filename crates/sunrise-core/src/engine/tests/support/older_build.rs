//! What `core-v0.2.0` sends a newly certified device, for a test that plays it
//! (`Keychain::play_older_build`).

use rusqlite::Transaction;

use super::*;

impl Engine {
    /// `backfill_key_envelopes` as that release has it, past the checks that are
    /// the same: the first key of every epoch held, a planted one too, to a
    /// device it has not been told was sent that epoch. The envelope names no
    /// other holder and is sealed under the live vault-meta epoch, whatever it
    /// carries.
    pub(in crate::engine) fn backfill_as_core_v0_2_0(
        &self,
        tx: &Transaction<'_>,
        device_id: &[u8; 16],
        device_pub: &[u8; 32],
        now_ms: u64,
    ) -> rusqlite::Result<u32> {
        let mut sent = 0;
        for (stream_id, epoch) in Keychain::held_epochs_tx(tx)? {
            if self.keychain.was_told_sealed(&stream_id, epoch, device_id) {
                continue;
            }
            let keys = self.keychain.stream_keys_at(&stream_id, epoch);
            let Some(key) = keys.first() else {
                continue;
            };
            let hpke_ciphertext = self
                .keychain
                .seal_key_envelope(device_pub, &stream_id, epoch, key, self.rng.as_ref())
                .unwrap();
            let inner = InnerOp::KeyEnvelope(KeyEnvelopePayload {
                stream_id,
                epoch,
                recipient: Recipient::Device(*device_id),
                key_id: stream_key_id(key),
                hpke_ciphertext,
                held_by: Vec::new(),
                after: Vec::new(),
                identity: None,
            });
            self.emit_control_op(tx, &inner, now_ms, None)?;
            self.keychain.note_sealed(&stream_id, epoch, device_id);
            sent += 1;
        }
        Ok(sent)
    }
}
