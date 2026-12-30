//! What this vault says of the devices a relay may say otherwise of
//! ([`crate::relay_standing`], ADR-0086 §6).

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{params, Connection};
use sunrise_crypto::{decode_envelope, DeviceCert};
use sunrise_storage::Db;

use super::revocation_withdraw::own_withdrawals;
use super::{Engine, EngineError, META_STREAM};
use crate::bytes::to16;

/// The devices the account revoked, and those this device let back in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Standings {
    /// By device, the revocation the register reads.
    pub(crate) revoked: BTreeMap<[u8; 16], Made>,
    /// The devices whose revocation this device withdrew, and nobody made
    /// another of.
    pub(crate) withdrawn: BTreeSet<[u8; 16]>,
}

/// Who made a revocation, and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Made {
    pub(crate) by: [u8; 16],
    pub(crate) at_ms: u64,
    /// How far this vault has applied the ops of `by` in the vault-meta stream,
    /// without one missing, waiting for a key or parked: any past it may
    /// withdraw this.
    pub(crate) seen_seq: u64,
}

impl Engine {
    /// See [`Standings`]. Empty for a vault whose own device is revoked: what it
    /// knows of the others is as old as that.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn standings(&self, db: &Db) -> Result<Standings, EngineError> {
        let conn = db.conn();
        let me = self.keychain.device_id();
        let mut out = Standings::default();
        {
            let mut stmt =
                conn.prepare("SELECT device_id, revoked_by, cut_ms FROM device_revocations")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let Some(device) = to16(&r.get::<_, Vec<u8>>(0)?) else {
                    continue;
                };
                if device == me {
                    return Ok(Standings::default());
                }
                // No maker is on record of a revocation from before migration
                // 0017, and one whose cert is not here cannot be named, nor
                // asked to undo it. This device stands in for it.
                let by = to16(&r.get::<_, Vec<u8>>(1)?);
                let by = match by {
                    Some(by) if self.signing_key_of(db, &by)?.is_some() => by,
                    _ => me,
                };
                out.revoked.insert(
                    device,
                    Made {
                        by,
                        at_ms: u64::try_from(r.get::<_, i64>(2)?).unwrap_or(0),
                        seen_seq: 0,
                    },
                );
            }
        }
        let makers: BTreeSet<[u8; 16]> = out.revoked.values().map(|made| made.by).collect();
        for maker in makers {
            let seen_seq = seen_seq(conn, &maker)?;
            for made in out.revoked.values_mut().filter(|made| made.by == maker) {
                made.seen_seq = seen_seq;
            }
        }
        let head = self.current_identity(conn)?;
        out.withdrawn = own_withdrawals(conn, &head, &me)?
            .into_iter()
            .filter(|device| !out.revoked.contains_key(device))
            .collect();
        Ok(out)
    }

    /// The key `device` signs with: this device's own, or as its cert here
    /// states it.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn signing_key_of(
        &self,
        db: &Db,
        device: &[u8; 16],
    ) -> Result<Option<[u8; 32]>, EngineError> {
        if *device == self.keychain.device_id() {
            return Ok(Some(self.keychain.device_signing_pub()));
        }
        let cert = Self::lookup_device_cert(db, device)?;
        Ok(cert
            .and_then(|cert| DeviceCert::from_cbor(&cert).ok())
            .map(|cert| cert.body.d_s_pub))
    }
}

fn seen_seq(conn: &Connection, device: &[u8; 16]) -> Result<u64, EngineError> {
    // The cursor ends at the first gap that was not passed, and counts a parked op,
    // which this build keeps without having applied it. An op may be missing from one
    // that was.
    let applied: Option<i64> = conn.query_row(
        "SELECT MIN(seq) FROM (
            SELECT last_applied_seq AS seq FROM sync_cursors
             WHERE stream_id = ?1 AND device_id = ?2
            UNION ALL
            SELECT o.seq - 1 FROM ops o JOIN parked_ops p ON p.op_id = o.op_id
             WHERE o.stream_id = ?1 AND o.device_id = ?2
            UNION ALL
            SELECT seq FROM chain_expected
             WHERE stream_id = ?1 AND device_id = ?2 AND op_hash = zeroblob(32))",
        params![&META_STREAM[..], &device[..]],
        |r| r.get(0),
    )?;
    let mut seen = applied.map_or(0, |seq| u64::try_from(seq).unwrap_or(0));
    let mut stmt = conn.prepare("SELECT envelope FROM deferred_ops WHERE stream_id = ?1")?;
    let mut rows = stmt.query(params![&META_STREAM[..]])?;
    while let Some(r) = rows.next()? {
        match decode_envelope(&r.get::<_, Vec<u8>>(0)?) {
            Ok(env) if env.device_id == *device => seen = seen.min(env.seq.saturating_sub(1)),
            _ => {}
        }
    }
    Ok(seen)
}
