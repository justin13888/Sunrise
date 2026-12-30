//! A recovery code across an identity rotation (ADR-0070): the rotation that
//! retires a code, the chain record a device pins beside the recovery blob,
//! and seeding a recovered vault from that record.
//!
//! `identity` owns the fold and the rotation's single op. This module owns
//! what the recovery code needs from them:
//!
//! - **A rotation that retires the code** mints the vault-meta epoch its
//!   transition is sealed under before the identity moves, sealed to the
//!   devices alone, so no holder of the outgoing `ID_D_priv` can seal a
//!   competing transition that outranks it; then rotates every Stream, so the
//!   identity copies of the epochs written from now on are the successor's.
//! - **The chain record** is the fold's links, genesis to head, as the relay
//!   pins them. A device whose code is older than the head reads it before it
//!   can verify anything else.
//! - **Seeding** stores those links in a vault restored from the code and
//!   walks the carry shares to the head.

use rusqlite::{params, OptionalExtension};
use serde_bytes::ByteBuf;
use sunrise_crypto::{ChainLink, IdentityChain, IdentityTransitionBody, IdentityTransitionSigs};
use sunrise_storage::Db;

use super::identity::RotationOutcome;
use super::oplog::EnvelopeRecipients;
use super::{Engine, EngineError, META_STREAM};
use crate::bytes::{hex_short, to16, to32, to64};
use crate::control_op::IdentityTransitionPayload;
use crate::inner_op::{decode_inner_op, encode_inner_op, InnerOp};

/// What seeding a vault from the account's identity chain did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChainSeeded {
    /// Links this vault did not hold before.
    pub stored: usize,
    /// Whether this device now signs under the identity the chain ends at.
    pub at_head: bool,
}

/// One `identity_transitions` row, as the chain record needs it.
type LinkRow = (
    Vec<u8>,
    Vec<u8>,
    Vec<u8>,
    Vec<u8>,
    Vec<u8>,
    i64,
    i64,
    i64,
    Vec<u8>,
    Vec<u8>,
);

impl Engine {
    /// Seal this account's identity keys into a recovery blob under `seed`.
    ///
    /// A vault that has rotated holds a successor, so its blob names the
    /// genesis beside it, which is what the account record names and so what
    /// the AAD binds, and carries the vault-meta genesis keys a vault restored
    /// from it could not derive (ADR-0070 §2).
    ///
    /// # Errors
    /// [`crate::keychain::KeychainError::IdentitySecretAbsent`] on a device
    /// admitted by pairing, which holds no `ID_D_priv` to seal.
    pub(crate) fn seal_recovery_blob(
        &self,
        db: &Db,
        seed: &[u8; 32],
    ) -> Result<Vec<u8>, crate::keychain::KeychainError> {
        let keychain = &self.keychain;
        let (genesis_id, genesis_pub) = keychain.genesis_pair(db)?;
        if genesis_id == keychain.identity_id() {
            return keychain.seal_recovery_blob(seed, self.rng.as_ref());
        }
        let meta = keychain.stream_keys_at(&META_STREAM, 1);
        keychain.seal_recovery_blob_for(seed, Some((&genesis_pub, &meta)), self.rng.as_ref())
    }

    /// Rotate the identity and **retire the recovery code** (ADR-0070 §2).
    ///
    /// Three steps in one transaction, in an order that is the security argument:
    ///
    /// 1. A fresh vault-meta epoch, sealed to every current device and not to
    ///    the identity. Its identity copy, sealed to the outgoing `ID_D_pub`,
    ///    would reach exactly the holders of the old code this rotation is
    ///    for.
    /// 2. The rotation, which [`Self::rotate_identity_tx`] seals under the live
    ///    vault-meta epoch, now the one just minted.
    /// 3. With this device now under the successor: the identity copy of the
    ///    new vault-meta epoch, sealed to the successor, and a new epoch for
    ///    every other Stream. The epochs the old code's holder could open stop
    ///    being the ones the account writes under.
    ///
    /// # Errors
    /// As [`Self::rotate_identity`], checked before anything is minted, and
    /// [`EngineError::Invalid`] on a device this replica holds as revoked.
    pub(super) fn rotate_identity_retiring_code(
        &self,
        db: &mut Db,
    ) -> Result<RotationOutcome, EngineError> {
        if !self.keychain.can_rotate_identity() {
            // The same refusal, by the same function, before anything is
            // minted.
            return self.rotate_identity(db, None, false);
        }
        let me = self.keychain.device_id();
        let replaced = db.with_tx(|tx| {
            if !self.holds_the_identity_in_force(tx)? || self.is_revoked(tx, &me)? {
                return Ok(None);
            }
            let now_ms = self.clock.now_ms();
            self.replace_identity_retiring_code(tx, None, now_ms)
                .map(|(outcome, _)| Some(outcome))
        })?;
        replaced.ok_or_else(|| {
            EngineError::Invalid(
                "this device does not hold the account's current identity and cannot rotate it"
                    .into(),
            )
        })
    }

    /// The three steps of [`Self::rotate_identity_retiring_code`], in the caller's
    /// transaction, leaving `exclude` behind. Also returns the rows that name no Stream
    /// a key could be made for.
    ///
    /// # Errors
    /// As [`Self::rotate_identity_tx`].
    pub(super) fn replace_identity_retiring_code(
        &self,
        tx: &rusqlite::Transaction<'_>,
        exclude: Option<[u8; 16]>,
        now_ms: u64,
    ) -> rusqlite::Result<(RotationOutcome, Vec<Vec<u8>>)> {
        let before = self.control_key(tx, now_ms)?;
        let meta = self
            .keychain
            .mint_epoch(tx, &META_STREAM, self.rng.as_ref(), now_ms)?;
        self.emit_key_envelopes_to(
            tx,
            &META_STREAM,
            meta.0,
            &meta.1,
            now_ms,
            Some(&before),
            EnvelopeRecipients::DevicesOnly,
        )?;
        let outcome = self.rotate_identity_tx(tx, exclude, false)?;
        self.emit_key_envelopes_to(
            tx,
            &META_STREAM,
            meta.0,
            &meta.1,
            now_ms,
            Some(&before),
            EnvelopeRecipients::IdentityOnly,
        )?;
        let set = self.keychain.rotation_set(tx)?;
        for stream_id in set.streams.iter().filter(|s| **s != META_STREAM) {
            let (epoch, key) =
                self.keychain
                    .mint_epoch(tx, stream_id, self.rng.as_ref(), now_ms)?;
            self.emit_key_envelopes(tx, stream_id, epoch, &key, now_ms, Some(&meta))?;
        }
        Ok((outcome, set.unrotatable))
    }

    /// **Whether removing `device` retires the recovery code** (ADR-0089 §5): it, or a
    /// device that was removed before, may hold the code.
    ///
    /// False on a device that cannot replace the identity: its removal leaves the
    /// identity, and the code, as they are.
    pub(super) fn removal_retires_code(
        &self,
        conn: &rusqlite::Connection,
        device: &[u8; 16],
    ) -> rusqlite::Result<bool> {
        Ok(self.can_replace_the_identity(conn)?
            && (self.may_hold_the_code(conn, device)?
                || self.a_removed_device_may_hold_the_code(conn)?))
    }

    /// Whether this device can replace the identity in force.
    pub(super) fn can_replace_the_identity(
        &self,
        conn: &rusqlite::Connection,
    ) -> rusqlite::Result<bool> {
        Ok(self.keychain.can_rotate_identity() && self.holds_the_identity_in_force(conn)?)
    }

    /// **Whether `device` may hold what the recovery code opens now**, and with it the
    /// secret of the identity in force.
    ///
    /// The device the account was created on does, and so does each vault restored from
    /// the code. Nothing here says which of the others that is. It is not a device this
    /// one paired itself, since a pairing hands over no such key. Nor is it one that a
    /// replacement shut out: one not sealed to the code, made by another device, after
    /// the identity that `device` was last certified under.
    pub(super) fn may_hold_the_code(
        &self,
        conn: &rusqlite::Connection,
        device: &[u8; 16],
    ) -> rusqlite::Result<bool> {
        if Self::was_paired_here(conn, device)? {
            return Ok(false);
        }
        let under: Option<Vec<u8>> = conn
            .query_row(
                "SELECT identity_id FROM devices WHERE device_id = ?1",
                [&device[..]],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let chain = self.chain_identities(conn)?;
        let at = under
            .as_deref()
            .and_then(to16)
            .and_then(|id| chain.iter().position(|(on, _)| *on == id));
        let Some(at) = at else {
            return Ok(true);
        };
        let shut_out = self.followed_replacements(conn)?[at..]
            .iter()
            .any(|link| link.retired_code && link.maker != *device);
        Ok(!shut_out)
    }

    /// Whether any device that was removed [`Self::may_hold_the_code`].
    pub(super) fn a_removed_device_may_hold_the_code(
        &self,
        conn: &rusqlite::Connection,
    ) -> rusqlite::Result<bool> {
        for device in Self::removed_devices(conn)? {
            if self.may_hold_the_code(conn, &device)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Every device that a removal names which this one ever believed.
    fn removed_devices(conn: &rusqlite::Connection) -> rusqlite::Result<Vec<[u8; 16]>> {
        let ids = conn
            .prepare(
                "SELECT device_id FROM device_revocations
                 UNION SELECT device_id FROM device_read_bounds",
            )?
            .query_map([], |r| r.get::<_, Vec<u8>>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ids.iter().filter_map(|id| to16(id)).collect())
    }

    /// **The removals that the identity in force does not carry out**, on a device that
    /// can finish them by removing the device again. Empty on any other device.
    ///
    /// A device that was paired can remove one and cannot replace the identity. So the
    /// removed device may still hold its secret. And a device that somebody removed can be
    /// in the replacement this device follows, where the removal no longer counts.
    ///
    /// Only a device that the identity in force names. Where a replacement left it out,
    /// whoever made that one judged whether it holds the code, and may have paired it.
    pub(super) fn unfinished_removals(
        &self,
        conn: &rusqlite::Connection,
    ) -> rusqlite::Result<Vec<[u8; 16]>> {
        let mut out = Vec::new();
        if !self.can_replace_the_identity(conn)? {
            return Ok(out);
        }
        let head = self.current_identity(conn)?.identity_id;
        let me = self.keychain.device_id();
        for device in Self::removed_devices(conn)?
            .into_iter()
            .filter(|d| *d != me)
        {
            let named: bool = conn.query_row(
                "SELECT EXISTS (SELECT 1 FROM devices
                                WHERE device_id = ?1 AND identity_id = ?2)",
                params![&device[..], &head[..]],
                |r| r.get(0),
            )?;
            let unfinished = named
                && (!self.is_revoked(conn, &device)? || self.may_hold_the_code(conn, &device)?);
            if unfinished {
                out.push(device);
            }
        }
        Ok(out)
    }

    /// Whether this device signs under the identity the account has now.
    fn holds_the_identity_in_force(&self, conn: &rusqlite::Connection) -> rusqlite::Result<bool> {
        Ok(self.current_identity(conn)?.identity_id == self.keychain.identity_id())
    }

    /// Whether this device paired `device` itself.
    fn was_paired_here(conn: &rusqlite::Connection, device: &[u8; 16]) -> rusqlite::Result<bool> {
        conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM paired_here WHERE device_id = ?1)",
            params![&device[..]],
            |r| r.get(0),
        )
    }

    /// Record that this device paired `device`.
    pub(crate) fn note_paired_here(
        tx: &rusqlite::Transaction<'_>,
        device: &[u8; 16],
    ) -> rusqlite::Result<()> {
        tx.execute(
            "INSERT OR IGNORE INTO paired_here (device_id) VALUES (?1)",
            params![&device[..]],
        )?;
        Ok(())
    }

    /// The account's identity chain as this replica folds it, encoded for the
    /// relay; `None` when there is nothing to publish.
    ///
    /// Nothing, unless this device signs under the identity in force and this
    /// replica holds it as neither revoked nor read-bounded: the same rule a
    /// key bundle's publisher meets (ADR-0069 §3). An account that never
    /// rotated has no links, and nothing to publish either.
    ///
    /// # Errors
    /// Storage failures, and [`EngineError::Invalid`] for a chain that will
    /// not encode.
    pub(crate) fn identity_chain_plan(&self, db: &Db) -> Result<Option<Vec<u8>>, EngineError> {
        let conn = db.conn();
        let me = self.keychain.device_id();
        let chain = self.chain_identities(conn)?;
        let head = chain.last().map(|(id, _)| *id);
        if chain.len() < 2
            || head != Some(self.keychain.identity_id())
            || self.is_revoked(conn, &me)?
            || self.is_read_bounded(conn, &me)?
        {
            return Ok(None);
        }
        let Some(record) = self.identity_chain_record(conn)? else {
            return Ok(None);
        };
        record
            .encode()
            .map(Some)
            .map_err(|e| EngineError::Invalid(e.to_string()))
    }

    /// The account's identity chain as this replica folds it, genesis to the
    /// identity in force, with no link for an account that never rotated;
    /// `None` where a link the fold walked does not convert.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn identity_chain_record(
        &self,
        conn: &rusqlite::Connection,
    ) -> Result<Option<IdentityChain>, EngineError> {
        let chain = self.chain_identities(conn)?;
        let mut stmt = conn.prepare(
            "SELECT to_id_d_pub, roster_digest, shares_digest, prev_sig, next_sig,
                    meta_epoch, hlc_physical_ms, hlc_logical, emitter_device_id, payload
             FROM identity_transitions WHERE to_identity_id = ?1",
        )?;
        let mut links = Vec::with_capacity(chain.len() - 1);
        for pair in chain.windows(2) {
            let ((from, _), (to, to_s_pub)) = (pair[0], pair[1]);
            let row: Option<LinkRow> = stmt
                .query_row(params![&to[..]], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                        r.get(9)?,
                    ))
                })
                .optional()?;
            let link = row.and_then(
                |(d, roster, shares, prev, next, epoch, ms, logical, emitter, payload)| {
                    let carry_share = match decode_inner_op(&payload) {
                        Ok(InnerOp::IdentityTransition(p)) => {
                            p.identity_share.map(serde_bytes::ByteBuf::into_vec)
                        }
                        _ => None,
                    };
                    Some(ChainLink {
                        body: IdentityTransitionBody {
                            from_identity_id: from,
                            to_identity_id: to,
                            to_id_s_pub: to_s_pub,
                            to_id_d_pub: to32(&d)?,
                            roster_digest: to32(&roster)?,
                            shares_digest: to32(&shares)?,
                        },
                        sigs: IdentityTransitionSigs {
                            prev_sig: to64(&prev)?,
                            next_sig: to64(&next)?,
                        },
                        meta_epoch: u32::try_from(epoch).ok()?,
                        hlc_physical_ms: u64::try_from(ms).ok()?,
                        hlc_logical: u32::try_from(logical).ok()?,
                        emitter_device_id: to16(&emitter)?,
                        carry_share,
                    })
                },
            );
            // The fold verified this link from these very columns, so a row
            // that does not convert is not one it could have walked.
            let Some(link) = link else {
                return Ok(None);
            };
            links.push(link);
        }
        let (_, genesis_id_s_pub) = chain[0];
        Ok(Some(IdentityChain {
            genesis_id_s_pub,
            links,
        }))
    }

    /// Store the links of the account's identity chain in this vault and walk
    /// this device to the identity it ends at.
    ///
    /// What a vault restored from the recovery code does before it reads
    /// anything: every cert, snapshot record and key bundle it will meet
    /// verifies only under an identity it can reach, and the ops that carry
    /// the transitions may be gone. The record must start at this vault's
    /// genesis and every link must verify; each is stored as a transition row
    /// with no roster, which the transition's own op fills in when it arrives
    /// (`apply_control_op`). Then [`Self::recompute_identity_head`] opens the
    /// carry share of each link in turn.
    ///
    /// # Errors
    /// [`EngineError::Invalid`] for a record that is malformed, of another
    /// account, or holds a link that does not verify; storage failures.
    pub(crate) fn seed_identity_chain(
        &self,
        db: &mut Db,
        bytes: &[u8],
    ) -> Result<ChainSeeded, EngineError> {
        let invalid = |e: sunrise_crypto::IdentityChainError| {
            EngineError::Invalid(format!("identity chain: {e}"))
        };
        let record = IdentityChain::decode(bytes).map_err(invalid)?;
        let (genesis, _) = self
            .keychain
            .genesis_pair(db)
            .map_err(|e| EngineError::Keychain(e.to_string()))?;
        record.verify(&genesis).map_err(invalid)?;
        let (head, _) = record.head();
        let stored = db.with_tx(|tx| {
            let before = self.chain_identities(tx)?;
            let mut stored = 0usize;
            for link in &record.links {
                let stub = InnerOp::IdentityTransition(Box::new(IdentityTransitionPayload {
                    from_identity_id: link.body.from_identity_id,
                    to_identity_id: link.body.to_identity_id,
                    to_id_s_pub: link.body.to_id_s_pub,
                    to_id_d_pub: link.body.to_id_d_pub,
                    roster: Vec::new(),
                    device_shares: Vec::new(),
                    identity_share: link.carry_share.clone().map(ByteBuf::from),
                    prev_sig: link.sigs.prev_sig,
                    next_sig: link.sigs.next_sig,
                }));
                let payload =
                    encode_inner_op(&stub).map_err(|_| rusqlite::Error::ExecuteReturnedResults)?;
                stored += tx.execute(
                    "INSERT OR IGNORE INTO identity_transitions
                     (to_identity_id, from_identity_id, to_id_s_pub, to_id_d_pub,
                      meta_epoch, hlc_physical_ms, hlc_logical, emitter_device_id,
                      payload, prev_sig, next_sig, roster_digest, shares_digest, arrived)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?,
                             (SELECT ifnull(max(arrived), 0) + 1 FROM identity_transitions))",
                    params![
                        &link.body.to_identity_id[..],
                        &link.body.from_identity_id[..],
                        &link.body.to_id_s_pub[..],
                        &link.body.to_id_d_pub[..],
                        i64::from(link.meta_epoch),
                        i64::try_from(link.hlc_physical_ms).unwrap_or(i64::MAX),
                        i64::from(link.hlc_logical),
                        &link.emitter_device_id[..],
                        payload,
                        &link.sigs.prev_sig[..],
                        &link.sigs.next_sig[..],
                        &link.body.roster_digest[..],
                        &link.body.shares_digest[..],
                    ],
                )?;
            }
            self.follow_the_chain(tx, &before)?;
            Ok(stored)
        })?;
        let at_head = self.keychain.identity_id() == head;
        tracing::info!(
            ev = "core.identity.chain_seeded",
            head_h = hex_short(&head),
            n_total = record.links.len() as u64,
            n_imported = stored as u64,
            result = if at_head { "ok" } else { "behind" },
            "the account's identity chain was stored and this device walked its carry shares"
        );
        Ok(ChainSeeded { stored, at_head })
    }
}

/// Whether a stored transition payload is a seeded one: a row
/// [`Engine::seed_identity_chain`] wrote from the chain record, which carries
/// no roster. An honest transition's roster always names its emitter, so an
/// empty one is never an op's.
pub(super) fn is_seeded_payload(payload: &[u8]) -> bool {
    matches!(
        decode_inner_op(payload),
        Ok(InnerOp::IdentityTransition(p)) if p.roster.is_empty()
    )
}
