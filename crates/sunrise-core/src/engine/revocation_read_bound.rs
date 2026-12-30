//! Read-bound claims (ADR-0078): a replica says in a `device.read_bound` op
//! which devices its own revocation fold bounded, and a replica believes the
//! claim of a sender nothing revokes.
//!
//! Split out of [`super::revocation`] because it is the one input to the read
//! bound the revocation ledger does not carry. The bound section of
//! [`Engine::refold_device_revocations`] says why no rule over the ledger
//! alone makes the bound converge: an honest ledger and a revoked device
//! back-dating a revocation are the same rows with the names changed. What
//! separates them is when a replica met the rows, and a claim carries that.
//!
//! Three steps, each run by the fold over what it has just computed:
//!
//! - [`bound_from_claims`] writes a bound for each stored claim the fold
//!   believes (§3), marked `from_claim`.
//! - [`Engine::claim_read_bounds`] emits a claim for each bound of this
//!   replica's own fold it has not claimed yet (§2), once the vault requires
//!   `core.read_bound`.
//! - [`Engine::apply_device_read_bound`] stores a received claim, whatever its
//!   sender's standing, capped per sender (§6), and folds again.

use super::revocation::RevokeLedgerRow;
use super::revocation_ledger::REVOKE_TARGETS_PER_SENDER;
use super::Engine;
use crate::bytes::{hex_bytes, hex_short};
use crate::control_op::DeviceReadBoundPayload;
use crate::feature::READ_BOUND_FEATURE;
use crate::inner_op::InnerOp;
use rusqlite::{params, OptionalExtension, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use sunrise_cbor::hlc::Hlc;

/// Who has revoked whom after the discount, as the fold computes it.
type Revokers = BTreeMap<Vec<u8>, BTreeSet<Vec<u8>>>;

/// One stored claim: `(sender, device_id, basis, recorded_at_ms)`.
type StoredClaim = (Vec<u8>, Vec<u8>, Vec<u8>, i64);

/// The live **ordinary** revocation pairs of one fold: the heads that are
/// revocations and name no identity, gated or not (ADR-0056 §2).
///
/// A claim is believed only while the pair it names is one of these (§3
/// (ii)), and the backlog claims a bound only while one of these names its
/// device (§2).
pub(super) struct OrdinaryPairs {
    /// Every live ordinary pair, as `(basis, device)`.
    pairs: BTreeSet<(Vec<u8>, Vec<u8>)>,
    /// Per device, the author of its greatest live ordinary pair in the
    /// fold's canonical order: the basis a backlog claim names.
    latest: BTreeMap<Vec<u8>, Vec<u8>>,
}

impl OrdinaryPairs {
    /// Read off the live heads `rows`, in the canonical ascending order the
    /// fold reads them, so a later pair overwrites an earlier one in
    /// `latest`.
    pub(super) fn of(rows: &[RevokeLedgerRow]) -> Self {
        let mut pairs = BTreeSet::new();
        let mut latest = BTreeMap::new();
        for row in rows {
            if row.authority_identity_id.is_some() || row.sender == row.revoked {
                continue;
            }
            pairs.insert((row.sender.clone(), row.revoked.clone()));
            latest.insert(row.revoked.clone(), row.sender.clone());
        }
        Self { pairs, latest }
    }
}

/// Whether `device`'s revoker set is empty after the discount: the standing a
/// claim's sender needs to be believed (§3 (i)), and the standing this replica
/// needs to claim anything (§2). There is no mutual-pair exception, because a
/// claim names no revoker.
fn ungated(revokers: &Revokers, device: &[u8]) -> bool {
    revokers.get(device).is_none_or(BTreeSet::is_empty)
}

/// The devices whose certificate is of an identity that was replaced. One that the
/// replacement kept has a certificate of the next identity.
pub(super) fn replaced_devices(conn: &rusqlite::Connection) -> rusqlite::Result<BTreeSet<Vec<u8>>> {
    let mut stmt = conn.prepare(
        "SELECT d.device_id FROM devices d
         JOIN replaced_identities r ON r.identity_id = d.identity_id",
    )?;
    let ids = stmt.query_map([], |r| r.get(0))?.collect();
    ids
}

/// Bound each device a stored claim the fold believes names (ADR-0078 §3).
/// Run by [`Engine::refold_device_revocations`] after its own upsert, so a
/// device its own fold bounds stays its own row.
///
/// A claim is believed when its sender is ungated at this fold (i), the
/// ordinary pair `(basis, device)` is live in this replica's ledger (ii), and
/// it does not name its sender (iii). A believed claim writes a row marked
/// `from_claim`, which is never claimed onward (§5), and changes nothing on a
/// row that is already there. Nothing here releases a bound: a claim can only
/// withhold keys.
///
/// The release of [`super::revocation_withdraw::release_withdrawn_read_bounds`]
/// fires only when no live pair names the device, and then every claim of it
/// fails (ii), so the two never fight over a row (T5).
pub(super) fn bound_from_claims(
    tx: &Transaction<'_>,
    ordinary: &OrdinaryPairs,
    revokers: &Revokers,
    replaced: &BTreeSet<Vec<u8>>,
) -> rusqlite::Result<()> {
    let mut stmt = tx.prepare(
        "SELECT sender, device_id, basis, recorded_at_ms FROM device_read_bound_claims
         ORDER BY sender, device_id, basis",
    )?;
    let claims: Vec<StoredClaim> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    drop(stmt);
    let mut bound = tx.prepare(
        "INSERT INTO device_read_bounds (device_id, first_bound_at_ms, from_claim)
         VALUES (?1, ?2, 1)
         ON CONFLICT(device_id) DO NOTHING",
    )?;
    for (sender, device, basis, recorded_at_ms) in claims {
        let believed = sender != device
            && !replaced.contains(&sender)
            && ungated(revokers, &sender)
            && ordinary.pairs.contains(&(basis, device.clone()));
        if believed && bound.execute(params![&device, recorded_at_ms])? > 0 {
            tracing::info!(
                ev = "core.device.read_bound_from_claim",
                subject_h = hex_bytes(&device[..device.len().min(4)]),
                sender_h = hex_bytes(&sender[..sender.len().min(4)]),
                "another replica's fold bounded a device, so this replica withholds its keys too"
            );
        }
    }
    Ok(())
}

impl Engine {
    /// Claim every read bound of this replica's own fold that it has not
    /// claimed yet (ADR-0078 §2). The last step of
    /// [`Self::refold_device_revocations`], over what it computed.
    ///
    /// A bound is claimed when all of these hold:
    ///
    /// - this replica's fold wrote it: not adopted from a sponsor, which
    ///   claims it itself, and not written by a claim (§5);
    /// - it has not been claimed since it was written (`claim_sent`);
    /// - a live ordinary pair names the device, and no authority row does,
    ///   since ADR-0058 already makes every replica bound that one. The basis
    ///   is the register's row when that row is ordinary, and otherwise the
    ///   device's greatest live ordinary pair;
    /// - the device is not this one, which a receiver would refuse;
    /// - this replica is ungated at this fold;
    /// - the vault requires `core.read_bound`. Where it does not yet, the
    ///   fold requires it when every other current device advertises it, and
    ///   only then: the feature is structural, so a build that lacked it
    ///   could write no entity (§7).
    ///
    /// So a bound is claimed in the transaction whose fold first writes it,
    /// when it can be, and otherwise at the first fold after that at which it
    /// can be. The second is §2's backlog: the bounds a replica held before
    /// the vault required the feature, a vault that diverged before this
    /// build included.
    pub(super) fn claim_read_bounds(
        &self,
        tx: &Transaction<'_>,
        ordinary: &OrdinaryPairs,
        register: &BTreeMap<Vec<u8>, RevokeLedgerRow>,
        authority_named: &BTreeSet<Vec<u8>>,
        revokers: &Revokers,
    ) -> rusqlite::Result<()> {
        if !self.features.iter().any(|f| f.id == READ_BOUND_FEATURE) {
            return Ok(());
        }
        let me = self.keychain.device_id();
        if !ungated(revokers, &me) {
            return Ok(());
        }
        let mut stmt = tx.prepare(
            "SELECT device_id FROM device_read_bounds
             WHERE from_sponsor = 0 AND from_claim = 0 AND claim_sent = 0
             ORDER BY device_id",
        )?;
        let unclaimed: Vec<Vec<u8>> = stmt
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        drop(stmt);
        let due: Vec<([u8; 16], [u8; 16])> = unclaimed
            .into_iter()
            .filter(|device| device[..] != me[..] && !authority_named.contains(device))
            .filter_map(|device| {
                let basis = register
                    .get(&device)
                    .filter(|r| r.authority_identity_id.is_none())
                    .map(|r| &r.sender)
                    .or_else(|| ordinary.latest.get(&device))?;
                Some((
                    <[u8; 16]>::try_from(device.as_slice()).ok()?,
                    <[u8; 16]>::try_from(basis.as_slice()).ok()?,
                ))
            })
            .collect();
        if due.is_empty() {
            return Ok(());
        }
        let now_ms = self.clock.now_ms();
        if !self.vault_requires(tx, READ_BOUND_FEATURE)?
            && !self.require_if_unanimous(tx, READ_BOUND_FEATURE, now_ms)?
        {
            return Ok(());
        }
        for (device_id, basis) in due {
            let op = InnerOp::DeviceReadBound(DeviceReadBoundPayload { device_id, basis });
            let seal_under = self.revocation_key(tx, now_ms)?;
            self.emit_control_op(tx, &op, now_ms, Some(&seal_under))?;
            // The ledger holds this replica's own claims too, as a peer's
            // holds them, so every replica's ledger is the same function of
            // the op set. The stamp is the one the emit just took.
            store_claim(tx, &me, &device_id, &basis, self.hlc.peek(), now_ms)?;
            cap_read_bound_claims(tx, &me, &device_id, &basis)?;
            tx.execute(
                "UPDATE device_read_bounds SET claim_sent = 1 WHERE device_id = ?",
                params![&device_id[..]],
            )?;
            tracing::info!(
                ev = "core.device.read_bound_claimed",
                subject_h = hex_short(&device_id),
                "this replica's fold bounded a device, and it told the account"
            );
        }
        Ok(())
    }

    /// Apply one `device.read_bound`, from a peer (ADR-0078 §3).
    ///
    /// Stored whatever its sender's standing, as a revocation is, and folded:
    /// [`Self::refold_device_revocations`] decides at every fold whether the
    /// claim is believed, so the answer does not depend on whether it arrived
    /// before or after the rows around it. A claim naming its own sender is
    /// refused (§3 (iii)): a replica does not bound itself. A sender keeps at
    /// most [`REVOKE_TARGETS_PER_SENDER`] claims (§6).
    pub(super) fn apply_device_read_bound(
        &self,
        tx: &Transaction<'_>,
        p: &DeviceReadBoundPayload,
        sender: &[u8; 16],
        hlc: Hlc,
        now_ms: u64,
    ) -> rusqlite::Result<()> {
        if p.device_id == *sender {
            tracing::warn!(
                ev = "core.device.read_bound_refused",
                reason = "self",
                sender_h = hex_short(sender),
                "a device claimed to have bounded its own reads"
            );
            return Ok(());
        }
        store_claim(tx, sender, &p.device_id, &p.basis, hlc, now_ms)?;
        if !cap_read_bound_claims(tx, sender, &p.device_id, &p.basis)? {
            tracing::warn!(
                ev = "core.device.read_bound_refused",
                reason = "sender_over_cap",
                sender_h = hex_short(sender),
                subject_h = hex_short(&p.device_id),
                "a device has made more read-bound claims than one sender may keep"
            );
        }
        self.refold_device_revocations(tx)?;
        Self::release_orphan_read_bounds(tx)?;
        Ok(())
    }
}

/// Store one claim, keeping the greatest stamp the triple was claimed at.
///
/// The greatest rather than the first, because the cap ranks by it: a sender
/// that claims the same triple twice then leaves the same row whichever copy
/// arrives first, so the cap evicts the same rows in every arrival order.
/// `recorded_at_ms` is this replica's reading when it first stored the
/// triple, and a re-delivery does not move it.
fn store_claim(
    tx: &Transaction<'_>,
    sender: &[u8; 16],
    device: &[u8; 16],
    basis: &[u8; 16],
    hlc: Hlc,
    now_ms: u64,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO device_read_bound_claims
             (sender, device_id, basis, op_hlc_ms, op_hlc_logical, recorded_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(sender, device_id, basis) DO UPDATE
             SET op_hlc_ms = excluded.op_hlc_ms, op_hlc_logical = excluded.op_hlc_logical
             WHERE (excluded.op_hlc_ms, excluded.op_hlc_logical) > (op_hlc_ms, op_hlc_logical)",
        params![
            &sender[..],
            &device[..],
            &basis[..],
            i64::try_from(hlc.physical_ms).unwrap_or(i64::MAX),
            i64::from(hlc.logical),
            i64::try_from(now_ms).unwrap_or(i64::MAX),
        ],
    )?;
    Ok(())
}

/// Keep at most [`REVOKE_TARGETS_PER_SENDER`] of `sender`'s claims, evicting
/// by the rule [`Engine::cap_device_revoke_targets`] applies to a sender's
/// revocation pairs (ADR-0078 §6): the greatest stamps stay, ties broken on
/// the device and then the basis, so the order is total within one sender
/// and the same rows go in every arrival order. Returns whether the claim
/// `(sender, device, basis)` is still held.
///
/// It costs only the sender over the cap: its own claims, which an honest
/// replica makes one per device its fold bounded. Evicting one can only make
/// a receiver withhold fewer keys on that sender's word, never more.
fn cap_read_bound_claims(
    tx: &Transaction<'_>,
    sender: &[u8; 16],
    device: &[u8; 16],
    basis: &[u8; 16],
) -> rusqlite::Result<bool> {
    tx.execute(
        "WITH ranked AS (
             SELECT device_id, basis,
                    ROW_NUMBER() OVER (
                        ORDER BY op_hlc_ms DESC, op_hlc_logical DESC,
                                 device_id DESC, basis DESC
                    ) AS pos
             FROM device_read_bound_claims
             WHERE sender = ?1
         )
         DELETE FROM device_read_bound_claims
         WHERE sender = ?1
           AND (device_id, basis) IN (SELECT device_id, basis FROM ranked WHERE pos > ?2)",
        params![&sender[..], REVOKE_TARGETS_PER_SENDER],
    )?;
    let kept: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM device_read_bound_claims
             WHERE sender = ?1 AND device_id = ?2 AND basis = ?3",
            params![&sender[..], &device[..], &basis[..]],
            |r| r.get(0),
        )
        .optional()?;
    Ok(kept.is_some())
}
