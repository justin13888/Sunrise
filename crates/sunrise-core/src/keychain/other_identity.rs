//! Which Stream keys go with an account identity this device does not know
//! (issue #1600, ADR-0041 §Decision 4).
//!
//! The account identity is replaced to shut out a device that holds its secret: the
//! one the account was created on, or one restored from the recovery code. A relay
//! can send a device the keys made after that and hold the replacement back. The
//! device then takes the old identity for the one in force, and whatever it seals to
//! that opens for the device that was shut out. So whoever sends a key names the
//! identity it is under (`KeyEnvelopePayload::identity`), and a device seals no key
//! to its own identity that is said to go with one it does not know.
//!
//! Whether a revocation is missing says nothing of this. The relay can deliver that
//! and hold back the replacement alone.
//!
//! It is a claim, believed while whoever made it is not cut off here.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, Transaction};
use sunrise_crypto::STREAM_KEY_ID_LEN;

use super::rows::insert_identity_name;
use super::Keychain;
use crate::bytes::to16;
use crate::control_op::KeyEnvelopePayload;

/// What a key names whose maker had not moved to the identity it is for.
pub(crate) const NEXT_IDENTITY: [u8; 16] = [0; 16];

/// `(stream_id, epoch, key_id)`.
type KeyName = ([u8; 16], u32, [u8; STREAM_KEY_ID_LEN]);

/// The account identities a device knows.
pub(crate) struct KnownIdentities {
    /// Every one the account has had, and every one that lost to a sibling.
    pub(crate) ids: BTreeSet<[u8; 16]>,
    /// The vault-meta epoch each replacement was sealed under, with the device
    /// that made it. That key names [`NEXT_IDENTITY`].
    pub(crate) sealed_under: BTreeSet<([u8; 16], u32)>,
}

impl Keychain {
    /// The keys here that are said to go with an identity not in `known`, each with
    /// one such identity. Not those this device made: it sealed them to its own.
    ///
    /// `only` narrows it to one key.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn of_another_identity_tx(
        tx: &Transaction<'_>,
        known: &KnownIdentities,
        only: Option<KeyName>,
    ) -> rusqlite::Result<BTreeMap<KeyName, [u8; 16]>> {
        let one = if only.is_some() {
            "i.stream_id = ?1 AND i.epoch = ?2 AND i.key_id = ?3"
        } else {
            "?1 IS NULL AND ?2 IS NULL AND ?3 IS NULL"
        };
        let mut stmt = tx.prepare(&format!(
            "SELECT i.stream_id, i.epoch, i.key_id, i.named_by, i.identity_id
             FROM stream_key_identities i
             JOIN stream_keys k ON k.stream_id = i.stream_id AND k.epoch = i.epoch
                               AND k.key_id = i.key_id AND k.source != 'local'
             WHERE {one} AND i.named_by NOT IN (SELECT device_id FROM device_read_bounds)
             ORDER BY i.identity_id"
        ))?;
        let (stream, epoch, key_id) = match &only {
            Some((stream, epoch, key_id)) => (Some(&stream[..]), Some(*epoch), Some(&key_id[..])),
            None => (None, None, None),
        };
        let mut rows = stmt.query(rusqlite::params![stream, epoch, key_id])?;
        let mut out = BTreeMap::new();
        while let Some(r) = rows.next()? {
            let (stream, epoch): (Vec<u8>, u32) = (r.get(0)?, r.get(1)?);
            let (key_id, by, identity): (Vec<u8>, Vec<u8>, Vec<u8>) =
                (r.get(2)?, r.get(3)?, r.get(4)?);
            let (Some(stream), Ok(key_id), Some(by), Some(identity)) = (
                to16(&stream),
                <[u8; STREAM_KEY_ID_LEN]>::try_from(key_id),
                to16(&by),
                to16(&identity),
            ) else {
                continue;
            };
            let knows = if identity == NEXT_IDENTITY {
                known.sealed_under.contains(&(by, epoch))
            } else {
                known.ids.contains(&identity)
            };
            if !knows {
                // One with a name is worth more to whoever is told than none.
                out.insert((stream, epoch, key_id), identity);
            }
        }
        Ok(out)
    }

    /// Whether a device believed here says a key goes with `identity`.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn was_told_of_identity(
        conn: &Connection,
        identity: &[u8; 16],
    ) -> rusqlite::Result<bool> {
        conn.query_row(
            "SELECT EXISTS (
                 SELECT 1 FROM stream_key_identities i WHERE i.identity_id = ?1
                   AND i.named_by NOT IN (SELECT device_id FROM device_read_bounds))",
            [&identity[..]],
            |r| r.get(0),
        )
    }

    /// Record the identity `sender` says its key goes with, whomever the envelope is
    /// addressed to.
    // `self` is read only by the `cfg(test)` branch below, as in `fresh_key`.
    #[allow(clippy::unused_self)]
    pub(super) fn record_named_identity(
        &self,
        tx: &Transaction<'_>,
        p: &KeyEnvelopePayload,
        sender: &[u8; 16],
    ) -> rusqlite::Result<()> {
        #[cfg(test)]
        if self.is_older_build() {
            return Ok(());
        }
        let Some(identity) = &p.identity else {
            return Ok(());
        };
        insert_identity_name(tx, (&p.stream_id, p.epoch, &p.key_id), sender, identity)
    }
}
