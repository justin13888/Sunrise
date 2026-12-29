//! Which revocations a Stream key was made or passed on after, and which of them
//! this device still lacks (issue #1600, ADR-0041 §Decision 4).
//!
//! A relay can send a device an epoch and hold back the revocation the epoch was
//! minted for. The device then takes the revoked one for a member, and would
//! answer its certificate with the epoch. So whoever sends a key names the
//! revocations it knew of (`KeyEnvelopePayload::after`), and a device that lacks
//! one leaves the certificate to those that do not.
//!
//! It is a claim and is not checked. A false one can delay a key and gives nobody
//! one. It decides nothing about what this device reads or writes under.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{params, Transaction};
use sunrise_crypto::STREAM_KEY_ID_LEN;

use super::Keychain;
use crate::bytes::to16;
use crate::control_op::{KeyEnvelopePayload, KnownRevocation};

/// The most revocations one `key_envelope` names, and the most a recipient
/// records from one.
pub(crate) const MAX_KNOWN_REVOCATIONS: usize = 64;

/// Over a `stream_key_revocations` row aliased `r`: it is believed, and this
/// device lacks the revocation. It has it where it bounds the device's reads, and
/// where it knows that the revocation was withdrawn. Having seen it is not enough:
/// where this device does not believe it, whoever named it did.
///
/// A device can hold two revocations of another, its own and one the account
/// identity signed, and withdraw one of them (ADR-0058 §6). Only a withdrawal of the
/// same kind counts. One named with no revoker is withdrawn by whoever is not cut
/// off, since nobody can say who would have to.
const UNHEARD: &str = "(
    NOT EXISTS (SELECT 1 FROM device_read_bounds n WHERE n.device_id = r.named_by)
    AND NOT EXISTS (SELECT 1 FROM device_read_bounds b WHERE b.device_id = r.device_id)
    AND NOT EXISTS (
        SELECT 1 FROM device_revoke_ops w
        WHERE w.kind = 'withdraw' AND w.revoked_device_id = r.device_id
          AND (w.op_hlc_ms, w.op_hlc_logical) > (r.op_hlc_ms, r.op_hlc_logical)
          AND CASE WHEN r.revoked_by = zeroblob(16)
              THEN w.sender NOT IN (SELECT device_id FROM device_read_bounds)
              ELSE w.sender = r.revoked_by
                   AND (w.authority_identity_id IS NOT NULL) = r.by_identity END))";

/// `(device_id, revoked_by, hlc_ms, hlc_logical, by_identity)`, as SQLite has them.
type Row = (Vec<u8>, Option<Vec<u8>>, Option<i64>, Option<i64>, bool);

fn read((device_id, revoked_by, ms, logical, by_identity): &Row) -> Option<KnownRevocation> {
    Some(KnownRevocation {
        device_id: to16(device_id)?,
        // The empty id of a row from before migration 0017 names nobody either.
        revoked_by: revoked_by.as_deref().and_then(to16).unwrap_or_default(),
        hlc_ms: ms.and_then(|ms| u64::try_from(ms).ok()).unwrap_or(0),
        hlc_logical: logical.and_then(|n| u32::try_from(n).ok()).unwrap_or(0),
        by_identity: *by_identity,
    })
}

impl Keychain {
    /// What an envelope with the key says it comes after: every revocation this
    /// device holds, then those it was told of with the key and lacks.
    ///
    /// Its own go out with every key, whoever made it. No device that is cut off
    /// here is owed any, and a recipient told of it knows not to serve it.
    ///
    /// A device two others revoked is named once for each: one of them can
    /// withdraw. A revoker that is itself cut off here is not named. Only it could
    /// withdraw, so the key would be kept back for good. The device is then named
    /// with no revoker, at the time of the last revocation of it or, where this
    /// device has none, of the cut. Devices with a certificate here come first and the latest
    /// cut before the others, so that the cap drops what everybody knows best.
    ///
    /// # Errors
    /// SQLite failure.
    // `self` is read only by the `cfg(test)` branch below, as in `fresh_key`.
    #[allow(clippy::unused_self)]
    pub(crate) fn known_revocations_tx(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
        key_id: [u8; STREAM_KEY_ID_LEN],
    ) -> rusqlite::Result<Vec<KnownRevocation>> {
        #[cfg(test)]
        if self.is_older_build() {
            return Ok(Vec::new());
        }
        let mut stmt = tx.prepare(
            "WITH live AS (
                 SELECT o.revoked_device_id, o.sender, o.op_hlc_ms, o.op_hlc_logical,
                        o.authority_identity_id IS NOT NULL AS by_identity,
                        ROW_NUMBER() OVER (
                            PARTITION BY o.revoked_device_id, o.sender,
                                         o.authority_identity_id IS NOT NULL
                            ORDER BY o.op_hlc_ms DESC, o.op_hlc_logical DESC) AS pos
                 FROM device_revoke_ops o
                 WHERE o.kind = 'revoke'
                   AND o.sender NOT IN (SELECT device_id FROM device_read_bounds)
                   AND NOT EXISTS (
                       SELECT 1 FROM device_revoke_ops w
                       WHERE w.kind = 'withdraw' AND w.sender = o.sender
                         AND w.revoked_device_id = o.revoked_device_id
                         AND (w.authority_identity_id IS NOT NULL)
                             = (o.authority_identity_id IS NOT NULL)
                         AND (w.op_hlc_ms, w.op_hlc_logical) > (o.op_hlc_ms, o.op_hlc_logical)))
             SELECT b.device_id, l.sender,
                    COALESCE(l.op_hlc_ms, (
                        SELECT MAX(o.op_hlc_ms) FROM device_revoke_ops o
                        WHERE o.kind = 'revoke' AND o.revoked_device_id = b.device_id
                    ), b.first_bound_at_ms),
                    l.op_hlc_logical, COALESCE(l.by_identity, 0)
             FROM device_read_bounds b
             LEFT JOIN live l ON l.revoked_device_id = b.device_id AND l.pos = 1
             ORDER BY NOT EXISTS (SELECT 1 FROM devices d WHERE d.device_id = b.device_id),
                      b.first_bound_at_ms DESC, b.device_id, l.sender, l.by_identity
             LIMIT ?1",
        )?;
        let limit = i64::try_from(MAX_KNOWN_REVOCATIONS).unwrap_or(i64::MAX);
        let own = stmt
            .query_map([limit], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<rusqlite::Result<Vec<Row>>>()?;
        let told = Self::told_revocations_tx(tx, (*stream_id, epoch, key_id))?;
        let mut out: Vec<KnownRevocation> = Vec::new();
        for known in own.iter().filter_map(read).chain(told) {
            let same = |k: &KnownRevocation| {
                (k.device_id, k.revoked_by, k.by_identity)
                    == (known.device_id, known.revoked_by, known.by_identity)
            };
            if !out.iter().any(same) {
                out.push(known);
            }
        }
        out.truncate(MAX_KNOWN_REVOCATIONS);
        Ok(out)
    }

    /// The revocations the key is said to come after that this device lacks, at most
    /// [`MAX_KNOWN_REVOCATIONS`].
    ///
    /// Each revoked device is there once before any is there twice. A device nobody
    /// told this one was removed can say what it likes of a key, and could otherwise
    /// push its own removal off the list with many words on another device.
    ///
    /// # Errors
    /// SQLite failure.
    pub(super) fn told_revocations_tx(
        tx: &Transaction<'_>,
        (stream_id, epoch, key_id): ([u8; 16], u32, [u8; STREAM_KEY_ID_LEN]),
    ) -> rusqlite::Result<Vec<KnownRevocation>> {
        let mut stmt = tx.prepare(&format!(
            "SELECT DISTINCT r.device_id, r.revoked_by, r.op_hlc_ms, r.op_hlc_logical, r.by_identity
             FROM stream_key_revocations r
             WHERE r.stream_id = ?1 AND r.epoch = ?2 AND r.key_id = ?3 AND {UNHEARD}
             ORDER BY r.op_hlc_ms DESC, r.op_hlc_logical DESC, r.device_id, r.revoked_by"
        ))?;
        let rows = stmt
            .query_map(params![&stream_id[..], epoch, &key_id[..]], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })?
            .collect::<rusqlite::Result<Vec<Row>>>()?;
        let mut said: BTreeMap<[u8; 16], usize> = BTreeMap::new();
        let mut told: Vec<(usize, KnownRevocation)> = rows
            .iter()
            .filter_map(read)
            .map(|known| {
                let nth = said.entry(known.device_id).or_default();
                *nth += 1;
                (*nth, known)
            })
            .collect();
        told.sort_by_key(|(nth, _)| *nth);
        told.truncate(MAX_KNOWN_REVOCATIONS);
        Ok(told.into_iter().map(|(_, known)| known).collect())
    }

    /// Record the revocations `sender` says its key comes after, whomever the
    /// envelope is addressed to. Stored whoever says it, and believed while that
    /// device is not cut off here, as who holds the key is.
    ///
    /// A device with no certificate here is recorded as well. Its certificate may
    /// be what the relay sends next. An envelope costs at most
    /// [`MAX_KNOWN_REVOCATIONS`] rows, each of which it carries itself.
    // `self` is read only by the `cfg(test)` branch below, as in `fresh_key`.
    #[allow(clippy::unused_self)]
    pub(super) fn record_known_revocations(
        &self,
        tx: &Transaction<'_>,
        p: &KeyEnvelopePayload,
        sender: &[u8; 16],
    ) -> rusqlite::Result<()> {
        #[cfg(test)]
        if self.is_older_build() {
            return Ok(());
        }
        let key = (&p.stream_id, p.epoch, &p.key_id[..]);
        Self::insert_known_revocations(tx, key, &p.after, sender)
    }

    /// Store that `named_by` says the key comes after each of `after`.
    pub(super) fn insert_known_revocations(
        tx: &Transaction<'_>,
        (stream_id, epoch, key_id): (&[u8; 16], u32, &[u8]),
        after: &[KnownRevocation],
        named_by: &[u8; 16],
    ) -> rusqlite::Result<()> {
        for known in after.iter().take(MAX_KNOWN_REVOCATIONS) {
            tx.execute(
                "INSERT INTO stream_key_revocations
                     (stream_id, epoch, key_id, named_by, device_id, revoked_by,
                      op_hlc_ms, op_hlc_logical, by_identity)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT DO UPDATE SET
                     op_hlc_ms = excluded.op_hlc_ms, op_hlc_logical = excluded.op_hlc_logical
                 WHERE (excluded.op_hlc_ms, excluded.op_hlc_logical)
                     > (op_hlc_ms, op_hlc_logical)",
                params![
                    &stream_id[..],
                    epoch,
                    key_id,
                    &named_by[..],
                    &known.device_id[..],
                    &known.revoked_by[..],
                    i64::try_from(known.hlc_ms).unwrap_or(i64::MAX),
                    known.hlc_logical,
                    known.by_identity,
                ],
            )?;
        }
        Ok(())
    }

    /// Whether a certificate is not to be answered with the key here: it is said
    /// to come after a revocation this device lacks ([`UNHEARD`]).
    ///
    /// Not where this device made the key. It answers for what it made, so that a
    /// false claim leaves a new device somebody to have the key from.
    ///
    /// Nor where nobody said anything of the key, as with one from an older build,
    /// a pairing grant or a key bundle.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn is_early_tx(
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
        key_id: [u8; STREAM_KEY_ID_LEN],
    ) -> rusqlite::Result<bool> {
        tx.query_row(
            &format!(
                "SELECT EXISTS (
                     SELECT 1 FROM stream_keys k
                     WHERE k.stream_id = ?1 AND k.epoch = ?2 AND k.key_id = ?3
                       AND k.source != 'local' AND EXISTS (
                         SELECT 1 FROM stream_key_revocations r
                         WHERE r.stream_id = k.stream_id AND r.epoch = k.epoch
                           AND r.key_id = k.key_id AND {UNHEARD}))"
            ),
            params![&stream_id[..], epoch, &key_id[..]],
            |r| r.get(0),
        )
    }

    /// The devices the key is said to have been kept from by a revocation this
    /// device lacks.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn unheard_revoked_tx(
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
        key_id: [u8; STREAM_KEY_ID_LEN],
    ) -> rusqlite::Result<BTreeSet<[u8; 16]>> {
        let mut stmt = tx.prepare(&format!(
            "SELECT r.device_id FROM stream_key_revocations r
             WHERE r.stream_id = ?1 AND r.epoch = ?2 AND r.key_id = ?3 AND {UNHEARD}"
        ))?;
        let ids = stmt
            .query_map(params![&stream_id[..], epoch, &key_id[..]], |r| {
                r.get::<_, Vec<u8>>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ids.iter().filter_map(|id| to16(id)).collect())
    }
}
