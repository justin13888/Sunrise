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
//! The other direction is a device that has yet to hear, and seals a key it makes to
//! the old identity. Whoever knows better reads with that key and does not write under
//! it (`WRITABLE_KEY`), so the next write mints above.
//!
//! It is a claim. It counts while whoever made it is not cut off here, and after that
//! where that device gave this one the key (`super::predicates::keeps_its_word`).

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension, Transaction};
use sunrise_crypto::{stream_key_id, BundledKey, STREAM_KEY_ID_LEN};

use super::predicates::{keeps_its_word, removed_here};
use super::rows::insert_identity_name;
use super::Keychain;
use crate::bytes::to16;
use crate::control_op::KeyEnvelopePayload;

/// What a key names whose maker had not moved to the identity it is for. Whoever
/// passes such a key on repeats it as the maker's, which the list of holders names.
pub(crate) const NEXT_IDENTITY: [u8; 16] = [0; 16];

/// Over a `stream_key_identities` row aliased `i`: it counts.
const IDENTITY_COUNTS: &str = keeps_its_word!("i");

/// `(stream_id, epoch, key_id)`.
type KeyName = ([u8; 16], u32, [u8; STREAM_KEY_ID_LEN]);

/// The account identities a device knows.
pub(crate) struct KnownIdentities {
    /// Every one the account has had, and every one that lost to a sibling.
    pub(crate) ids: BTreeSet<[u8; 16]>,
    /// The vault-meta epoch each replacement was sealed under, with the device
    /// that made it. A key of that device's at or below it that names
    /// [`NEXT_IDENTITY`] was for that replacement, or for a try before it.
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
             WHERE {one} AND {IDENTITY_COUNTS}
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
                let makers = Self::believed_makers_tx(tx, (&stream, epoch, &key_id), by)?;
                let moved = |m| known.sealed_under.range((m, epoch)..=(m, u32::MAX)).next();
                // Every one of them, since a removed device can say that it made the
                // key and replace the identity itself. None where its maker was cut
                // off, and has replaced nothing.
                makers.into_iter().all(|m| moved(m).is_some())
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

    /// Who made the key, as far as anybody whose word counts says, without those this
    /// device removed. `else_by` where nobody said.
    fn believed_makers_tx(
        tx: &Transaction<'_>,
        (stream, epoch, key_id): (&[u8; 16], u32, &[u8; STREAM_KEY_ID_LEN]),
        else_by: [u8; 16],
    ) -> rusqlite::Result<Vec<[u8; 16]>> {
        let mut stmt = tx.prepare(concat!(
            "SELECT DISTINCT o.made_by, ",
            removed_here!("o.made_by"),
            " FROM stream_key_origins o
             WHERE o.stream_id = ?1 AND o.epoch = ?2 AND o.key_id = ?3 AND ",
            keeps_its_word!("o"),
        ))?;
        let said = stmt
            .query_map(rusqlite::params![&stream[..], epoch, &key_id[..]], |r| {
                Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, bool>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if said.is_empty() {
            return Ok(vec![else_by]);
        }
        let makers = said.iter().filter(|(_, cut_off)| !cut_off);
        Ok(makers.filter_map(|(id, _)| to16(id)).collect())
    }

    /// The identity a member says it sealed the key to, where that one was replaced to
    /// shut a device out.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn shut_out_identity_of_tx(
        tx: &Transaction<'_>,
        (stream, epoch, key_id): KeyName,
    ) -> rusqlite::Result<Option<[u8; 16]>> {
        let id: Option<Vec<u8>> = tx
            .query_row(
                "SELECT i.identity_id FROM stream_key_identities i
                 JOIN shut_out_identities s ON s.identity_id = i.identity_id
                 WHERE i.stream_id = ?1 AND i.epoch = ?2 AND i.key_id = ?3
                   AND i.named_by NOT IN (SELECT device_id FROM cut_off_devices)
                 ORDER BY i.identity_id LIMIT 1",
                rusqlite::params![&stream[..], epoch, &key_id[..]],
                |r| r.get(0),
            )
            .optional()?;
        Ok(id.as_deref().and_then(to16))
    }

    /// Make `shut_out_identities` these. The table is what the transitions say, kept
    /// for [`super::predicates::WRITABLE_KEY`] to read.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn set_shut_out_identities_tx(
        tx: &Transaction<'_>,
        ids: &BTreeSet<[u8; 16]>,
    ) -> rusqlite::Result<()> {
        tx.execute("DELETE FROM shut_out_identities", [])?;
        let mut insert = tx.prepare("INSERT INTO shut_out_identities (identity_id) VALUES (?1)")?;
        ids.iter()
            .try_for_each(|id| insert.execute([&id[..]]).map(drop))
    }

    /// Make `replaced_identities` these, for the view `cut_off_devices` to read.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn set_replaced_identities_tx(
        tx: &Transaction<'_>,
        ids: &BTreeSet<[u8; 16]>,
    ) -> rusqlite::Result<()> {
        tx.execute("DELETE FROM replaced_identities", [])?;
        let mut insert = tx.prepare("INSERT INTO replaced_identities (identity_id) VALUES (?1)")?;
        ids.iter()
            .try_for_each(|id| insert.execute([&id[..]]).map(drop))
    }

    /// Record that this device sealed the key to its own account identity.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn record_own_identity(
        &self,
        tx: &Transaction<'_>,
        (stream, epoch, key_id): KeyName,
    ) -> rusqlite::Result<()> {
        #[cfg(test)]
        if self.is_older_build() {
            return Ok(());
        }
        let key = (&stream, epoch, &key_id[..]);
        insert_identity_name(tx, key, &self.device_id, &self.identity_id())
    }

    /// Record that `publisher` sealed the key to this device's account identity, in a
    /// key bundle this device opened.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn record_bundled_identity(
        &self,
        tx: &Transaction<'_>,
        k: &BundledKey,
        publisher: &[u8; 16],
    ) -> rusqlite::Result<()> {
        let key_id = stream_key_id(&k.key);
        let key = (&k.stream_id, k.epoch, &key_id[..]);
        insert_identity_name(tx, key, publisher, &self.identity_id())
    }

    /// Whether a device whose word counts says a key goes with `identity`.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn was_told_of_identity(
        conn: &Connection,
        identity: &[u8; 16],
    ) -> rusqlite::Result<bool> {
        conn.query_row(
            &format!(
                "SELECT EXISTS (
                     SELECT 1 FROM stream_key_identities i
                     WHERE i.identity_id = ?1 AND {IDENTITY_COUNTS})"
            ),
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
