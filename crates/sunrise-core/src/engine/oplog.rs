//! Op-log, outbox, stream-epoch and sync-cursor writes.
//!
//! Every function here writes `ops`, `outbox`, `stream_epochs` or
//! `sync_cursors`, and none of them knows what an entity is: each is handed an
//! already-encoded inner op and a routing stream id. This is the only module
//! that names `OpLog` or `Outbox` from `sunrise_storage`, which is what keeps
//! "one op, one envelope, one outbox row, inside the caller's transaction"
//! checkable in one place.

use crate::bytes::to16;
use crate::control_op::{KeyEnvelopePayload, KeyHolder, Recipient};
use crate::inner_op::{encode_inner_op, InnerOp};
use crate::keychain::{
    is_damaged_row, KeyToSend, Keychain, KnownIdentities, PairingStreamKeys, MAX_KEY_HOLDERS,
    NEXT_IDENTITY,
};
use rusqlite::{params, OptionalExtension, Transaction};
use std::collections::BTreeSet;
use sunrise_cbor::hlc::Hlc;
use sunrise_crypto::{stream_key_id, StreamKey};
use sunrise_domain::PRIVATE_DOMAIN_BYTES;
use sunrise_pairing::KeyStatements;
use sunrise_storage::{Db, OpLog, Outbox};
// `open_op_row` is the only user and is `#[cfg(test)]`.
use super::chain::{fold_chain, hash_of_stored, set_op_hash, writer_links};
use super::compaction::floor_seq;
use super::key_request::note_request;
use super::lww::LwwStamp;
use super::planted::{written_under, Author};
use super::share_grant::note_share_named_stream;
use super::{Engine, EngineError, META_STREAM};
#[cfg(test)]
use crate::bytes::hex_short;

/// Which recipients [`Engine::emit_key_envelopes_to`] seals a key to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EnvelopeRecipients {
    /// Every current device and the identity: the ordinary case.
    All,
    /// Every current device, and not the identity.
    DevicesOnly,
    /// The identity in force on this keychain, and no device.
    IdentityOnly,
    /// The identity, and each current device that none believed here says was
    /// sent the key ([`Keychain::was_sent_tx`]).
    Lacking,
}

/// The `(stream_id, epoch)` pairs a backfill minted.
type Minted = BTreeSet<([u8; 16], u32)>;

/// Which keys [`Engine::backfill_key_envelopes`] sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BackfillScope<'a> {
    /// Those no device is believed to have sent it already
    /// ([`Keychain::was_sent_tx`]): what a certificate, which a device may publish
    /// again, asks for.
    Missing,
    /// Those at these epochs, whoever is said to have sent them: what a device that
    /// lacks them asks for ([`Engine::answer_key_request`]). It gets no key that its
    /// certificate would not get it.
    Asked(&'a BTreeSet<([u8; 16], u32)>),
    /// Every key held, whoever is said to have sent it. A withdrawal's: a key
    /// that was sent may never have been opened.
    All,
}

impl Engine {
    /// Seal `inner_op` into a real [`sunrise_crypto::OpEnvelope`] under the routing stream's
    /// **live** epoch and append it to the op log, enqueueing it in the outbox
    /// — all inside the caller's transaction.
    ///
    /// `stream_id` is the op's *routing* stream (the meta stream for
    /// Stream/routine/control ops; the owning Stream for task ops); it is bound
    /// into the envelope and the outbox row. The signing device id is taken
    /// from the keychain, so envelope `seq` is per `(stream_id, device_id)`.
    ///
    /// If the stream has no key yet this mints epoch 1 and emits the
    /// `key_envelope` ops that give every other member of the account a copy —
    /// see [`Self::ensure_stream_epoch`]. That is the whole reason a key can
    /// never be minted silently: an epoch nobody was told about is an epoch
    /// whose ops nobody else can read.
    ///
    /// Only tests seal an op this way now, the way a peer's build would: every
    /// command goes through [`Self::append_and_fold`], which also folds it.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn ops_insert(
        &self,
        tx: &Transaction<'_>,
        op_id: &[u8; 16],
        stream_id: &[u8; 16],
        seq: u64,
        hlc: Hlc,
        inner_op: &[u8],
        inner_kind: &str,
        target_kind: &str,
        target_id: Option<&[u8; 16]>,
        applied_at_ms: Option<u64>,
        received_from: Option<&[u8; 16]>,
        received_at_ms: u64,
        deps: &[[u8; 16]],
    ) -> rusqlite::Result<()> {
        let (epoch, key) = self.ensure_stream_epoch(tx, stream_id, hlc.physical_ms)?;
        self.ops_insert_at(
            tx,
            op_id,
            stream_id,
            seq,
            hlc,
            inner_op,
            inner_kind,
            target_kind,
            target_id,
            applied_at_ms,
            received_from,
            received_at_ms,
            deps,
            epoch,
            &key,
        )
    }

    /// Insert an op into the log with the seal epoch chosen by the caller.
    ///
    /// A rotation needs this. The ops that *carry* the new keys have to be
    /// sealed under the **old** epoch: a device that does not yet hold the new
    /// key could not otherwise read the op that gives it one. Sealing them
    /// under the new epoch would be a deadlock — and one that only shows up on
    /// the second device, weeks later.
    ///
    /// A revoked device can read those rotation ops, because it still holds
    /// the old epoch. It cannot read the keys inside them. Its own
    /// `Recipient::Device` copy is not emitted — [`Self::emit_key_envelopes`]
    /// drops it from the list — and the identity copy sealed alongside is no
    /// longer openable by a device pairing admitted, because `PairingPayload`
    /// stopped carrying `ID_D_priv`. That pair is `#76`, and it is the whole of
    /// the read bound: either half alone is vacuous.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn ops_insert_at(
        &self,
        tx: &Transaction<'_>,
        op_id: &[u8; 16],
        stream_id: &[u8; 16],
        seq: u64,
        hlc: Hlc,
        inner_op: &[u8],
        inner_kind: &str,
        target_kind: &str,
        target_id: Option<&[u8; 16]>,
        applied_at_ms: Option<u64>,
        received_from: Option<&[u8; 16]>,
        received_at_ms: u64,
        deps: &[[u8; 16]],
        epoch: u32,
        stream_key: &StreamKey,
    ) -> rusqlite::Result<()> {
        // Every local op is sealed here, so this is the one place a feature
        // gate cannot be routed around (ADR-0045 §8): an op on a scope a
        // missing feature locks never reaches the log.
        self.seal_guard(tx, inner_op, target_kind)?;
        let device_id = self.keychain.device_id();
        let ts_ms = hlc.physical_ms;
        // Fields 14 and 15 (ADR-0043 §1–§2), from this op log, inside this
        // transaction.
        let chain = writer_links(tx, stream_id, &device_id, seq)?;
        let envelope = self
            .keychain
            .seal_chained_op_at(
                *stream_id,
                seq,
                hlc,
                inner_op,
                self.rng.as_ref(),
                epoch,
                stream_key,
                chain,
            )
            .map_err(|_| rusqlite::Error::ExecuteReturnedResults)?;
        if let Err(e) = OpLog::insert(
            tx,
            op_id,
            stream_id,
            &device_id,
            seq,
            ts_ms,
            &envelope,
            inner_kind,
            target_kind,
            target_id,
            applied_at_ms,
            received_from,
            received_at_ms,
            deps,
        ) {
            return match e {
                sunrise_storage::OpLogError::Sqlite(s) => Err(s),
                sunrise_storage::OpLogError::Db(_) => Err(rusqlite::Error::ExecuteReturnedResults),
            };
        }
        set_op_hash(tx, op_id, &hash_of_stored(&envelope))?;
        // Same-transaction outbox enqueue: the pending marker commits with the op.
        Outbox::enqueue(tx, op_id, stream_id, ts_ms)
            .map_err(|_| rusqlite::Error::ExecuteReturnedResults)?;
        // A device has certainly applied its own ops, so its own cursor belongs
        // in `sync_cursors` alongside every peer's. Without it the Subscribe
        // frame claims nothing about this device, and the relay — which filters
        // replay by those cursors — hands the device its entire own history
        // back on every reconnect for it to re-dedupe.
        upsert_sync_cursor(tx, stream_id, &device_id, received_at_ms)?;
        Ok(())
    }

    /// Mint the account's base epochs if they do not exist yet.
    ///
    /// A pairing payload is built from the keys this device *holds*, and a
    /// vault that has never written anything holds none — so a device paired
    /// from a freshly created account used to receive an empty `stream_keys`
    /// map. That was survivable only because it could open the identity-sealed
    /// copy of every `key_envelope` with the `ID_D_priv` the payload also
    /// carried. Neither is true now: without the vault-meta key a paired device
    /// cannot read a single control op, so it cannot even learn the keys it is
    /// missing, and it sits in `CatchingUp` forever parking everything.
    ///
    /// The private key domain (ADR-0046 §2) is minted alongside: it is the
    /// domain every account has whether or not the user has made a stream of
    /// their own, and it seals every task and block that belongs to none.
    ///
    /// `Core::open` is the only caller, and that placement is the point.
    /// `Core::export_pairing_payload` called it for one revision, which is
    /// where the need was discovered; it made opening a pairing screen a
    /// durable write that syncs, on a call every layer above had written
    /// against as a read. Having base epochs is an invariant of a vault rather
    /// than a fact about pairing, so it is established when the vault is
    /// opened. This is idempotent — it mints only where there is no key — so it also repairs a vault created before the
    /// move, and mints nothing on a device that imported the account's epochs
    /// from a pairing payload.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn ensure_base_epochs(&self, db: &mut Db) -> Result<(), EngineError> {
        let now_ms = self.clock.now_ms();
        db.with_tx(|tx| -> rusqlite::Result<()> {
            self.control_key(tx, now_ms)?;
            // Opening a vault is not a write: a Stream that has a key and needs
            // a new epoch gets it from the next one.
            if self
                .keychain
                .max_epoch_tx(tx, &PRIVATE_DOMAIN_BYTES)?
                .is_none()
            {
                self.ensure_stream_epoch(tx, &PRIVATE_DOMAIN_BYTES, now_ms)?;
            }
            Ok(())
        })
        .map_err(EngineError::Storage)
    }

    /// The live `(epoch, key)` for `stream_id`, minting the next epoch and
    /// telling every other member about it if the stream has none.
    ///
    /// "None" includes a stream whose epoch a read-bounded device is known to
    /// hold a key of ([`Keychain::current_epoch_tx`](crate::keychain::Keychain::current_epoch_tx)).
    /// This is the one place the rule of ADR-0041 §Decision 4 is enforced: the
    /// first device that knows of the cut and writes, rotates. Nothing rotates
    /// on hearing of one, so a Stream nobody writes to costs nothing, and
    /// several devices that write at once each mint one epoch and are done.
    ///
    /// The vault-meta stream mints here too. An op of the engine's own does not
    /// come here ([`Self::control_key`]).
    ///
    /// A device its own register calls revoked holds no pen
    /// ([`Self::rotate_stream_key`]), and on the vault-meta stream goes on
    /// under the epoch the others share.
    ///
    /// The order inside the first mint matters and is not incidental: the key
    /// row is written **before** the `key_envelope` ops are emitted, because
    /// emitting one resolves the vault-meta key, which re-enters here where the
    /// vault has none yet. With the row already present the re-entry ends at
    /// once; without it, minting the meta stream's own first key would recurse
    /// forever.
    pub(super) fn ensure_stream_epoch(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        now_ms: u64,
    ) -> rusqlite::Result<(u32, StreamKey)> {
        if let Some(found) = self.keychain.current_stream_key_tx(tx, stream_id)? {
            return Ok(found);
        }
        if *stream_id == META_STREAM {
            if let Some(shared) = self.keychain.control_key_tx(tx)? {
                if self.is_revoked(tx, &self.keychain.device_id())? {
                    return Ok(shared);
                }
            }
        }
        let (epoch, key) = self
            .keychain
            .mint_epoch(tx, stream_id, self.rng.as_ref(), now_ms)?;
        self.emit_key_envelopes(tx, stream_id, epoch, &key, now_ms, None)?;
        Ok((epoch, key))
    }

    /// The vault-meta `(epoch, key)` an op of the engine's own is sealed under
    /// ([`Keychain::control_key_tx`](crate::keychain::Keychain::control_key_tx)),
    /// minting only where the vault has no vault-meta key at all.
    pub(super) fn control_key(
        &self,
        tx: &Transaction<'_>,
        now_ms: u64,
    ) -> rusqlite::Result<(u32, StreamKey)> {
        match self.keychain.control_key_tx(tx)? {
            Some(found) => Ok(found),
            None => self.ensure_stream_epoch(tx, &META_STREAM, now_ms),
        }
    }

    /// The vault-meta `(epoch, key)` a revocation is sealed under, and a claim
    /// that a device's reads are bounded: the genesis, which the envelopes of
    /// the vault-meta epoch it causes travel under too.
    ///
    /// Whoever can open that epoch must be able to read why it was minted. A
    /// device that cannot goes on trusting the revoked device, and one more
    /// certificate from it has the epoch sealed to it. The live key need not be
    /// one the others hold: a cut-off device may have planted it here alone.
    pub(super) fn revocation_key(
        &self,
        tx: &Transaction<'_>,
        now_ms: u64,
    ) -> rusqlite::Result<(u32, StreamKey)> {
        let genesis = self.keychain.meta_genesis_tx(tx)?;
        #[cfg(test)]
        let genesis = genesis.filter(|_| !self.keychain.is_older_build());
        genesis.map_or_else(|| self.control_key(tx, now_ms), Ok)
    }

    /// Emit one `key_envelope` op per recipient for `(stream_id, epoch)`.
    ///
    /// Recipients are every **unrevoked** device other than this one — which
    /// already holds the key — plus the account identity, whose copy is what
    /// makes a recovery with no surviving device restore readable content
    /// rather than an empty vault.
    ///
    /// The exclusion of revoked devices is load-bearing here in a way it was
    /// not when `#76` was filed. It was vacuous then because the identity copy
    /// was sealed to `ID_D_pub` while pairing handed every device `ID_D_priv`:
    /// a device dropped from the recipient list opened the identity copy
    /// instead and lost nothing. `ID_D_priv` no longer travels in a
    /// `PairingPayload` — it exists only inside the recovery blob, behind the
    /// BIP-39 code — so the identity copy is now openable by the recovery-code
    /// holder alone, and dropping a device from this list is the whole of what
    /// stops it reading the epoch.
    ///
    /// The consequence for an unrevoked device is that this list is now the
    /// *only* way it learns an epoch minted after it paired, which is why
    /// [`Self::backfill_key_envelopes`] exists: a device certified after an
    /// epoch was minted would otherwise never receive it.
    ///
    /// `seal_under` chooses the epoch these ops are themselves sealed at; see
    /// [`Self::ops_insert_at`]. `None` means "whatever the meta stream's live
    /// epoch is", which is right for a first mint and wrong for a rotation.
    ///
    /// The envelopes of a vault-meta epoch are sealed under the vault-meta
    /// genesis whatever it says ([`Self::emit_key_envelopes_to`]).
    ///
    /// Every Stream-key rotation distributes its epoch through here, so this
    /// is also where the epoch is re-sealed to the Stream's share recipients
    /// ([`Self::reseal_shares`]), beside the account's own envelopes and
    /// sealed under the same `seal_under`. A first mint has no shares, and the
    /// re-seal finds none.
    pub(super) fn emit_key_envelopes(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
        key: &StreamKey,
        now_ms: u64,
        seal_under: Option<&(u32, StreamKey)>,
    ) -> rusqlite::Result<()> {
        self.emit_key_envelopes_to(
            tx,
            stream_id,
            epoch,
            key,
            now_ms,
            seal_under,
            EnvelopeRecipients::All,
        )?;
        self.reseal_shares(tx, stream_id, epoch, key, now_ms, seal_under)
    }

    /// [`Self::emit_key_envelopes`], to one of the two recipient classes or
    /// both.
    ///
    /// The split exists for one caller. A rotation that retires the recovery
    /// code (ADR-0070) mints the vault-meta epoch its transition is sealed
    /// under **before** the identity moves, and the identity copy of that
    /// key must not be sealed to the outgoing `ID_D_pub`: its holders are
    /// exactly who the rotation evicts, and an outgoing holder with the new
    /// epoch could seal a competing transition at it. So the devices get it
    /// first and the successor identity after.
    ///
    /// **A vault-meta epoch travels under the genesis**, the one epoch every
    /// admitted device holds. An envelope is a vault-meta op itself. Under the
    /// epoch being minted nobody could open it. Under the one before, only a
    /// device that holds *that* could, and a key planted with this device before
    /// it heard of a revocation is one no other member holds: every op of the
    /// engine's own would then be closed to them from there on.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn emit_key_envelopes_to(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
        key: &StreamKey,
        now_ms: u64,
        seal_under: Option<&(u32, StreamKey)>,
        to: EnvelopeRecipients,
    ) -> rusqlite::Result<()> {
        let key_id = stream_key_id(key);
        let genesis = if *stream_id == META_STREAM {
            self.keychain.meta_genesis_tx(tx)?
        } else {
            None
        };
        #[cfg(test)]
        let genesis = genesis.filter(|_| !self.keychain.is_older_build());
        let seal_under = genesis.as_ref().or(seal_under);
        let unheard = Keychain::unheard_revoked_tx(tx, stream_id, epoch, key_id)?;
        let after = self
            .keychain
            .known_revocations_tx(tx, stream_id, epoch, key_id)?;
        let known = self.known_identities(tx)?;
        let named = (*stream_id, epoch, key_id);
        let elsewhere = Self::told_identity(tx, &known, named)?;
        let identity = if to == EnvelopeRecipients::DevicesOnly {
            Some(NEXT_IDENTITY)
        } else {
            self.identity_to_name(tx, named, elsewhere)?
        };
        let mut recipients: Vec<(Recipient, [u8; 32])> = Vec::new();
        if to != EnvelopeRecipients::IdentityOnly {
            for (id, public) in self.members(tx)? {
                // One that may be cut off is not sent a key it lacks. Whoever
                // named the revocation sends it, if it was withdrawn.
                if to != EnvelopeRecipients::Lacking
                    || !(unheard.contains(&id)
                        || Keychain::was_sent_tx(tx, stream_id, epoch, key_id, &id)?)
                {
                    recipients.push((Recipient::Device(id), public));
                }
            }
        }
        // The identity known here can be one a removed device holds.
        if to != EnvelopeRecipients::DevicesOnly && elsewhere.is_none() {
            recipients.push((
                Recipient::Identity(self.keychain.identity_id()),
                self.keychain.identity_dh_pub(),
            ));
            self.keychain.record_own_identity(tx, named)?;
        }

        // Every envelope lists every device the key is sealed to. Whoever
        // opens one then knows at once whether a device it has cut off was
        // given the key too, and need not first receive the envelope addressed
        // to that device.
        // Where the key is one a cut-off device planted, its holders come first.
        let mut sealed_to = self
            .keychain
            .key_holders_tx(tx, stream_id, epoch, key_id, None)?;
        let members = recipients
            .iter()
            .filter_map(|(recipient, _)| match recipient {
                Recipient::Device(device_id) => Some(KeyHolder {
                    device_id: *device_id,
                }),
                Recipient::Identity(_) => None,
            })
            .filter(|h| !sealed_to.contains(h))
            .collect::<Vec<_>>();
        sealed_to.extend(members);
        for (recipient, recipient_pub) in recipients {
            let Ok(hpke_ciphertext) = self.keychain.seal_key_envelope(
                &recipient_pub,
                stream_id,
                epoch,
                key,
                self.rng.as_ref(),
            ) else {
                // A device whose stored `d_d_pub` is not a usable X25519 point
                // is skipped rather than failing the whole command: one corrupt
                // row must not make the vault unwritable.
                continue;
            };
            let mut held_by = sealed_to.clone();
            held_by.retain(|h| recipient != Recipient::Device(h.device_id));
            held_by.truncate(MAX_KEY_HOLDERS);
            #[cfg(test)]
            if self.keychain.is_older_build() {
                held_by.clear();
            }
            let inner = InnerOp::KeyEnvelope(KeyEnvelopePayload {
                stream_id: *stream_id,
                epoch,
                recipient,
                key_id,
                hpke_ciphertext,
                held_by,
                after: after.clone(),
                identity,
            });
            self.emit_control_op(tx, &inner, now_ms, seal_under)?;
            if let Recipient::Device(id) = recipient {
                let me = self.keychain.device_id();
                self.keychain
                    .record_key_recipient(tx, stream_id, epoch, key_id, &id, &me)?;
            }
        }
        Ok(())
    }

    /// The identity `key` is said to go with where this device does not know that
    /// one.
    pub(super) fn told_identity(
        tx: &Transaction<'_>,
        known: &KnownIdentities,
        key: ([u8; 16], u32, [u8; 8]),
    ) -> rusqlite::Result<Option<[u8; 16]>> {
        let told = Keychain::of_another_identity_tx(tx, known, Some(key))?;
        Ok(told.get(&key).copied())
    }

    /// What an envelope names as the identity `key` goes with: the one this device was
    /// `told` and does not know, or the replaced one the key was sealed to, so that
    /// either travels with the key. Else its own.
    fn identity_to_name(
        &self,
        tx: &Transaction<'_>,
        key: ([u8; 16], u32, [u8; 8]),
        told: Option<[u8; 16]>,
    ) -> rusqlite::Result<Option<[u8; 16]>> {
        #[cfg(test)]
        if self.keychain.is_older_build() {
            return Ok(None);
        }
        if told.is_some() {
            return Ok(told);
        }
        let shut_out = Keychain::shut_out_identity_of_tx(tx, key)?;
        Ok(Some(
            shut_out.unwrap_or_else(|| self.keychain.identity_id()),
        ))
    }

    /// The devices an epoch is sealed to, with their public keys: this one
    /// aside, every one certified by the identity in force that this replica has
    /// not read-bounded.
    pub(super) fn members(
        &self,
        tx: &Transaction<'_>,
    ) -> rusqlite::Result<Vec<([u8; 16], [u8; 32])>> {
        let head = self.current_identity(tx)?;
        let mut stmt = tx.prepare(
            // The anti-join against `device_read_bounds` is the read half
            // of revocation. A device the bound names gets no envelope for
            // any epoch minted afterwards, and since `ID_D_priv` stopped
            // travelling in a `PairingPayload` there is no second copy for
            // it to open instead.
            //
            // The presence of the row is the whole test -- there is no
            // `cut_ms` comparison, and [`Self::is_revoked`] explains at
            // length why a correct one is indistinguishable from this and
            // an incorrect one silently collapses to a wall clock after a
            // restart.
            //
            // This is also what the revoking transaction relies on for the
            // device it is revoking: `revoke_device` applies the op --
            // which folds the register and takes the bound -- before it
            // mints anything, so by the time any seal in that transaction
            // reaches this query the row is already here.
            //
            // What no test here closes: the bound is per-replica, so a
            // device that has not yet applied the `device_revoke` op has no
            // row to read and will seal this epoch to the revoked device.
            // Revocation propagates like every other op.
            //
            // The `identity_id` clause is the other half, and it does what
            // the anti-join structurally cannot. A revoked device that
            // mints a fresh id has no revocation row to be excluded by, so
            // the anti-join lets the new name through forever. What it does
            // not have is a cert under the identity *in force*: the
            // rotation that accompanies the revocation moves the head, and
            // the revoked device cannot follow, because the successor's
            // `ID_S_priv` travelled as HPKE shares sealed to the surviving
            // devices' `D_D_pub` and it is not one of them.
            //
            // This clause bounds every *subsequent* epoch, which is the
            // failure ADR-0032's alternative 3 could not close: a one-shot
            // check at admission time leaves the device on the recipient
            // list for everything minted afterwards.
            //
            // The anti-join is against `device_read_bounds` and **not**
            // against the register. Since ADR-0041 the register is derived
            // and can take a row back out — a revocation stops being
            // believed when the ledger shows its author was revoked first
            // — and a recipient gate that a later op can release is not a
            // gate. `device_read_bounds` keeps every row for an id with a
            // cert here (`migrations/0028_device_read_bounds.sql`; #315
            // releases only certless ids), so a device this replica once
            // excluded stays excluded from every epoch it mints
            // afterwards, whatever the device list says about it.
            "SELECT d.device_id, d.d_d_pub FROM devices d
             WHERE d.d_d_pub IS NOT NULL
               AND d.identity_id = ?1
               AND NOT EXISTS (
                   SELECT 1 FROM device_read_bounds b
                   WHERE b.device_id = d.device_id
               )",
        )?;
        let rows = stmt
            .query_map(params![&head.identity_id[..]], |r| {
                Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, public)| Some((to16(&id)?, public.try_into().ok()?)))
            .filter(|(id, _)| *id != self.keychain.device_id())
            .collect())
    }

    /// Emit the `key_envelope` ops that give `device_id` the keys this device
    /// holds, those `scope` selects, and return how many.
    ///
    /// # Which epoch the envelopes are sealed under
    ///
    /// An envelope is itself a vault-meta op, so the device has to open that op
    /// before it can open the key inside. Every envelope that carries a
    /// **vault-meta** key is therefore sealed under the vault-meta genesis
    /// ([`Keychain::meta_genesis_tx`]). Pairing hands a device the epochs of its
    /// day and recovery the genesis, so it is the one epoch an admitted device
    /// surely holds. The current epoch is the one the device is missing: an
    /// envelope under it carries the key that opens it (#1550), which is what
    /// stranded both a reinstated device and one whose certificate arrived
    /// after a rotation.
    ///
    /// The other envelopes go under the current epoch like any op. They wait
    /// in `deferred_ops` until the vault-meta keys arrive.
    ///
    /// Every key stays HPKE-sealed to `device_id` alone. What the genesis epoch
    /// exposes is the envelope's other fields: whoever holds it, a revoked
    /// device or a retired recovery code included, reads that the device was
    /// sent vault-meta epoch `N` with key id `K`, and who held that key
    /// (ADR-0056 §4).
    ///
    /// Vault-meta keys go first and epochs ascend ([`Keychain::held_epochs_tx`]'s
    /// order): a `core-v0.2.0` receiver refuses an epoch far above its highest,
    /// and each one it absorbs raises that.
    ///
    /// # Which keys
    ///
    /// Every key of the account's, all of them where two devices minted one
    /// epoch at once.
    ///
    /// A key a device now cut off planted here is sent only where no build could
    /// write under it ([`Self::keys_to_pass_on`]), because one that predates
    /// `held_by` takes it for this device's own. The envelope still names its
    /// holders ([`Keychain::key_holders_tx`]), for the sender that has not heard
    /// who is cut off.
    ///
    /// # When a certificate is applied
    ///
    /// Before `#76` this did not need to exist: a device left out of an epoch's
    /// recipient list opened the identity copy instead, so the gap between "an
    /// epoch was minted" and "the minter had heard of this device" closed itself.
    /// It does not close itself any more, and the gap is not rare — creating a
    /// Stream mints its first epoch, so a Stream created on one device while a
    /// second device's cert was still in flight would be unreadable on that second
    /// device permanently.
    ///
    /// Every device that applies the cert runs this, and that is deliberate:
    /// picking one emitter would mean picking a device that might be offline.
    /// The first emitter's envelopes say which keys the device was sent, so a device that applies those before it applies the cert
    /// emits nothing. The first round is still a race between however many
    /// devices are online, and absorption being idempotent is what makes that
    /// merely wasteful.
    ///
    /// The set is **every** epoch this replica holds, not the current one per
    /// stream. Current-epoch-only was the first shape and it was wrong for a
    /// reason that is ordinary rather than adversarial: a rotation landing
    /// between a device's pairing and its certificate leaves that device
    /// holding the payload's epochs and the live one, with a permanent hole in
    /// between. See [`Keychain::held_epochs_tx`] for the cost this trades
    /// against and for the derivation that was rejected.
    ///
    /// A **read-bounded** device is skipped, on the same presence test the
    /// recipient query uses, so this route cannot readmit a device the rotation
    /// just excluded. Without it, a revocation followed by the revoked device
    /// republishing its own cert would hand back everything the revocation had
    /// just rotated away.
    ///
    /// The test is [`Self::is_read_bounded`] and not [`Self::is_revoked`], and
    /// this is the site where the difference costs the most. The register is
    /// derived, so a revocation stops being believed once the ledger shows its
    /// author was revoked first; against the register this early return then
    /// stopped firing, and a single `DeviceCertPublish` from the unwound device
    /// pulled **every held epoch of every stream** back out — not merely the
    /// epochs minted from then on. `device_read_bounds` never gives a row back,
    /// so the hand-back stays closed however the device list changes.
    pub(super) fn backfill_key_envelopes(
        &self,
        tx: &Transaction<'_>,
        device_id: &[u8; 16],
        device_pub: &[u8; 32],
        now_ms: u64,
        scope: BackfillScope<'_>,
    ) -> rusqlite::Result<u32> {
        if *device_id == self.keychain.device_id() {
            return Ok(0);
        }
        if self.is_read_bounded(tx, device_id)? {
            return Ok(0);
        }
        // **This is the line that closes #105's round trip.**
        //
        // Step 4 of the issue is "`backfill_key_envelopes` then seals C' the
        // current epoch of every stream": a device revoked under one id mints a
        // fresh one, self-signs a cert with the `ID_S_priv` it kept, publishes
        // it, and this function hands the new name every key the revocation had
        // just rotated away. The revocation register cannot stop it — the new
        // id is not in it and never was — and no check on the cert can either,
        // because the cert is genuine.
        //
        // What stops it is that the cert is genuine under the *wrong* identity.
        // A rotation accompanies the revocation, so the head has moved; the
        // `DeviceCertPublish` arm recorded which chain identity verified the
        // cert; and a device whose row names anything but the head is not a
        // member. Nothing here is a judgement about the device — it is a
        // comparison of two stored values, so every replica holding the same op
        // set reaches the same answer.
        let head = self.current_identity(tx)?;
        let member: Option<Vec<u8>> = tx
            .query_row(
                "SELECT identity_id FROM devices WHERE device_id = ?",
                params![&device_id[..]],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        if member.as_deref().and_then(to16) != Some(head.identity_id) {
            return Ok(0);
        }
        #[cfg(test)]
        if self.keychain.is_older_build() {
            return self.backfill_as_core_v0_2_0(tx, device_id, device_pub, now_ms);
        }
        let genesis = self.keychain.meta_genesis_tx(tx)?;
        let (keys, minted) = self.keys_to_pass_on(tx, now_ms)?;
        let known = self.known_identities(tx)?;
        // Read once: nothing below mints, and it walks the vault-meta epochs.
        let mut control = None;
        let mut sent = 0;
        let mut answered = BTreeSet::new();
        for KeyToSend {
            stream_id,
            epoch,
            key,
        } in &keys
        {
            let (stream_id, epoch, key_id) = (*stream_id, *epoch, stream_key_id(key));
            if matches!(scope, BackfillScope::Asked(keys) if !keys.contains(&(stream_id, epoch))) {
                continue;
            }
            // The mint sealed its epoch to this device under an epoch it may
            // not hold, so that one does not count as sent.
            if scope == BackfillScope::Missing
                && !minted.contains(&(stream_id, epoch))
                && Keychain::was_sent_tx(tx, &stream_id, epoch, key_id, device_id)?
            {
                continue;
            }
            if self.is_kept_from(tx, &known, (stream_id, epoch, key_id), device_id, scope)? {
                continue;
            }
            let seal_under = genesis.as_ref().filter(|_| stream_id == META_STREAM);
            let seal_under = match seal_under {
                Some(genesis) => genesis,
                None => match &mut control {
                    Some(read) => read,
                    unread => unread.insert(self.control_key(tx, now_ms)?),
                },
            };
            let Ok(hpke_ciphertext) = self.keychain.seal_key_envelope(
                device_pub,
                &stream_id,
                epoch,
                key,
                self.rng.as_ref(),
            ) else {
                continue;
            };
            let held_by =
                self.keychain
                    .key_holders_tx(tx, &stream_id, epoch, key_id, Some(device_id))?;
            let inner = InnerOp::KeyEnvelope(KeyEnvelopePayload {
                stream_id,
                epoch,
                recipient: Recipient::Device(*device_id),
                key_id,
                hpke_ciphertext,
                held_by,
                after: self
                    .keychain
                    .known_revocations_tx(tx, &stream_id, epoch, key_id)?,
                // One said to go with an identity this device does not know is kept back.
                identity: self.identity_to_name(tx, (stream_id, epoch, key_id), None)?,
            });
            self.emit_control_op(tx, &inner, now_ms, Some(seal_under))?;
            let me = self.keychain.device_id();
            self.keychain
                .record_key_recipient(tx, &stream_id, epoch, key_id, device_id, &me)?;
            answered.insert((stream_id, epoch));
            sent += 1;
        }
        if matches!(scope, BackfillScope::Asked(_)) {
            for at in answered {
                note_request(tx, device_id, at, now_ms)?;
            }
        }
        Ok(sent)
    }

    /// Whether a backfill leaves this key to a device that knows more of it.
    ///
    /// A withdrawal is the user's word that the device is a member. A certificate is
    /// only the device's own. Neither says anything of a revocation of this very device
    /// that somebody else made.
    ///
    /// A key that goes with an account identity this device does not know goes to
    /// nobody. Whoever that identity shut out can certify a new device under the one
    /// before, and nothing here says that it did. A device that knows the identity
    /// answers, and this one does once it hears.
    fn is_kept_from(
        &self,
        tx: &Transaction<'_>,
        known: &KnownIdentities,
        (stream_id, epoch, key_id): ([u8; 16], u32, [u8; 8]),
        device_id: &[u8; 16],
        scope: BackfillScope<'_>,
    ) -> rusqlite::Result<bool> {
        if Self::told_identity(tx, known, (stream_id, epoch, key_id))?.is_some() {
            return Ok(true);
        }
        let early = Keychain::is_early_tx(tx, &stream_id, epoch, key_id)?;
        Ok(match scope {
            BackfillScope::Missing | BackfillScope::Asked(_) => {
                early
                    || Keychain::left_to_its_publisher_tx(tx, (stream_id, epoch, key_id))?.is_some()
                    || self
                        .keychain
                        .maker_is_unheard_tx(tx, &stream_id, epoch, key_id, device_id)?
            }
            BackfillScope::All => {
                early
                    && Keychain::unheard_revoked_tx(tx, &stream_id, epoch, key_id)?
                        .contains(device_id)
            }
        })
    }

    /// The keys a backfill sends ([`Keychain::keys_to_pass_on_tx`]), after
    /// minting what it needs to send them. Returns the `(stream_id, epoch)`
    /// pairs it minted.
    ///
    /// Two things need an epoch:
    ///
    /// * **A Stream this device could not write to without one**
    ///   ([`Self::mint_missing_epochs`]). The recipient would be left with the
    ///   epochs below, which a device cut off earlier may hold (#1572).
    /// * **A key kept back that an op here is sealed under.** A device that had
    ///   not heard of the revocation wrote under it, and without it the
    ///   recipient never reads what it wrote. The epoch goes above the key,
    ///   which is then sent to read with. A key planted for nothing costs no
    ///   epoch. An op that arrives here after the backfill is not covered; the
    ///   next backfill, or the withdrawal repeated, is.
    ///
    /// A Stream it knows only from the grant it was paired with
    /// ([`Keychain::is_only_granted_tx`]) is left to whoever gave it, unless this
    /// device wrote there itself. On the vault-meta stream that is its
    /// certificate, which the other one has ([`Self::share_what_a_newcomer_wrote_under`]).
    ///
    /// Several devices can apply one certificate and mint here at once. Each
    /// mints what its next write to the Stream would, and a mint starts no
    /// backfill, so there is no second round.
    fn keys_to_pass_on(
        &self,
        tx: &Transaction<'_>,
        now_ms: u64,
    ) -> rusqlite::Result<(Vec<KeyToSend>, Minted)> {
        // A revoked device holds no pen ([`Self::rotate_stream_key`]).
        if self.is_revoked(tx, &self.keychain.device_id())? {
            return Ok((self.keychain.keys_to_pass_on_tx(tx)?.send, Minted::new()));
        }
        let mut granted = BTreeSet::new();
        for stream_id in Self::streams_with_keys(tx)? {
            if self.keychain.is_only_granted_tx(tx, &stream_id)?
                && (stream_id == META_STREAM || !self.wrote_to(tx, &stream_id)?)
            {
                granted.insert(stream_id);
            }
        }
        let mut minted = self.mint_missing_epochs(tx, &granted, now_ms)?;
        let mut written = Vec::new();
        let held_back = self.keychain.keys_to_pass_on_tx(tx)?.held_back;
        for (stream_id, keys) in held_back {
            if granted.contains(&stream_id) {
                continue;
            }
            let used = written_under(tx, &stream_id, &keys, Author::NotCutOff)?;
            let Some(top) = used.iter().map(|(epoch, _)| *epoch).max() else {
                continue;
            };
            if let Some(epoch) = self.mint_above(tx, &stream_id, top, now_ms)? {
                minted.insert((stream_id, epoch));
            }
            written.extend(used.into_iter().map(|(epoch, key)| KeyToSend {
                stream_id,
                epoch,
                key,
            }));
        }
        let mut send = self.keychain.keys_to_pass_on_tx(tx)?.send;
        send.retain(|key| !granted.contains(&key.stream_id));
        written.retain(|key| !send.contains(key));
        send.append(&mut written);
        send.sort_by_key(|k| (k.stream_id, k.epoch));
        Ok((send, minted))
    }

    /// Whether this device ever wrote to `stream_id`.
    fn wrote_to(&self, tx: &Transaction<'_>, stream_id: &[u8; 16]) -> rusqlite::Result<bool> {
        tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM ops WHERE stream_id = ? AND device_id = ?)",
            params![&stream_id[..], &self.keychain.device_id()[..]],
            |r| r.get(0),
        )
    }

    /// The Streams this device holds any key of.
    pub(super) fn streams_with_keys(tx: &Transaction<'_>) -> rusqlite::Result<Vec<[u8; 16]>> {
        let mut streams: Vec<[u8; 16]> = Keychain::held_epochs_tx(tx)?
            .into_iter()
            .map(|(stream_id, _)| stream_id)
            .collect();
        streams.dedup();
        Ok(streams)
    }

    /// Mint an epoch for each Stream held here, but for those in `leave`, that
    /// has none this device could write under, as its next write there would.
    /// Returns the `(stream_id, epoch)` pairs it minted.
    ///
    /// A Stream whose live key is damaged gets none: a mint would be an
    /// unannounced rotation ([`Keychain::current_stream_key_tx`]). Nor does any
    /// where the vault-meta key its envelopes would be sealed under is the
    /// damaged one.
    pub(super) fn mint_missing_epochs(
        &self,
        tx: &Transaction<'_>,
        leave: &BTreeSet<[u8; 16]>,
        now_ms: u64,
    ) -> rusqlite::Result<Minted> {
        let intact = |found: rusqlite::Result<bool>| match found {
            Err(e) if is_damaged_row(&e) => Ok(None),
            found => found.map(Some),
        };
        let mut minted = Minted::new();
        if intact(self.keychain.control_key_tx(tx).map(|k| k.is_some()))?.is_none() {
            return Ok(minted);
        }
        for stream_id in Self::streams_with_keys(tx)? {
            if leave.contains(&stream_id) {
                continue;
            }
            let live = self.keychain.current_stream_key_tx(tx, &stream_id);
            if intact(live.map(|k| k.is_some()))? == Some(false) {
                let (epoch, _) = self.ensure_stream_epoch(tx, &stream_id, now_ms)?;
                minted.insert((stream_id, epoch));
            }
        }
        Ok(minted)
    }

    /// The Stream keys a pairing grant hands a joiner
    /// ([`Keychain::pairing_stream_keys_tx`]), after minting an epoch for each
    /// Stream this device could not write to without one
    /// ([`Self::mint_missing_epochs`]).
    ///
    /// The next write here would mint it anyway. Left until then, the joiner
    /// would be handed the epochs below, which the one above superseded. Only
    /// the sponsor does this, for one pairing, so it is one mint per Stream. A
    /// Stream left without a live key is left out of the grant.
    ///
    /// With them, what this device was told of a key and lacks itself
    /// ([`Keychain::granted_statements_tx`]).
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn pairing_stream_keys(
        &self,
        db: &mut Db,
    ) -> Result<(PairingStreamKeys, KeyStatements), sunrise_storage::DbError> {
        let now_ms = self.clock.now_ms();
        db.with_tx(|tx| {
            self.mint_missing_epochs(tx, &BTreeSet::new(), now_ms)?;
            let keys = self.keychain.pairing_stream_keys_tx(tx)?;
            let known = self.known_identities(tx)?;
            let said = self.keychain.granted_statements_tx(tx, &known, &keys)?;
            Ok((keys, said))
        })
    }

    /// Log one control op into the vault-meta stream.
    ///
    /// The epoch is resolved **before** the sequence number is read, and that
    /// order is load-bearing. Resolving it can mint the vault-meta stream's own
    /// first key, which emits `key_envelope` ops into this same stream; a `seq`
    /// read before that happened would already be taken by the time this op
    /// reached the log, and `ops` has a `UNIQUE(stream_id, device_id, seq)`.
    /// The op would be ignored, and its outbox row would then fail its foreign
    /// key — which is exactly how this was found.
    pub(super) fn emit_control_op(
        &self,
        tx: &Transaction<'_>,
        inner: &InnerOp,
        now_ms: u64,
        seal_under: Option<&(u32, StreamKey)>,
    ) -> rusqlite::Result<()> {
        let blob = encode_inner_op(inner).map_err(|_| rusqlite::Error::ExecuteReturnedResults)?;
        let (epoch, key) = match seal_under {
            Some((epoch, key)) => (*epoch, key.clone()),
            None => self.control_key(tx, now_ms)?,
        };
        let op_id = self.fresh_op_id(now_ms);
        let seq = self.next_seq_tx(tx, &META_STREAM)?;
        let hlc = self.hlc.send();
        // A grant this device logs is never applied here, so the set of
        // Streams a grant has named learns of it now (migration 0058).
        if let InnerOp::ShareGrant(p) = inner {
            note_share_named_stream(tx, &p.grant)?;
        }
        self.ops_insert_at(
            tx,
            &op_id,
            &META_STREAM,
            seq,
            hlc,
            &blob,
            inner.inner_kind(),
            inner.target_kind(),
            None,
            Some(now_ms),
            None,
            now_ms,
            &[],
            epoch,
            &key,
        )
    }

    /// Everything a write to `stream`'s log needs, taken inside `tx` and in
    /// the one order that is safe.
    ///
    /// The order is the whole value of this function, and it is not obvious
    /// enough to be left to eleven call sites to remember. Resolving the epoch
    /// can **mint** a key, and minting emits a `key_envelope` op per
    /// recipient into the vault-meta stream. For a vault-meta write, which
    /// mints the vault-meta stream's own first key, that is the same stream,
    /// so a sequence number taken before the epoch is already spent by the
    /// time the caller's op reaches the log. `ops` has a `UNIQUE(stream_id, device_id, seq)` and
    /// [`OpLog::insert`] is `INSERT OR IGNORE`, so the losing op vanishes
    /// without a word and its outbox row then fails its foreign key.
    ///
    /// That defect was fixed once for `emit_control_op` (`60ee61d`) and once
    /// for `create_stream` (`#214`) before it was clear that the right fix was
    /// to make it unstatable. There is now no way for a command to obtain a
    /// `seq` outside a transaction that has already resolved the epoch,
    /// because this is the only thing that hands one out, through
    /// [`Engine::append_and_fold`].
    ///
    /// The [`LwwStamp`] comes with it because [`Engine::lww_stamp`] must be
    /// called **once** per emitted op and the `seq` it carries is this one;
    /// handing back a `seq` without its stamp invites a caller to stamp with a
    /// second [`HlcClock::send`](crate::config::HlcClock::send).
    pub(super) fn log_slot(
        &self,
        tx: &Transaction<'_>,
        stream: &[u8; 16],
        now_ms: u64,
    ) -> rusqlite::Result<LogSlot> {
        let (epoch, key) = self.ensure_stream_epoch(tx, stream, now_ms)?;
        // A shared Stream's recipients verify this op under a cert logged
        // in the Stream under this epoch (ADR-0076 §1), so it goes first and
        // takes its `seq` before this op's.
        self.ensure_own_writer_cert(tx, stream, (epoch, &key), now_ms)?;
        let seq = self.next_seq_tx(tx, stream)?;
        let lww = self.lww_stamp(seq);
        Ok(LogSlot {
            epoch,
            key,
            seq,
            lww,
        })
    }

    /// Next `seq` for `(stream_id, this device)`, read inside a transaction so it
    /// sees uncommitted inserts from earlier in the same transaction.
    ///
    /// Never at or below this device's own compaction floor, whose rows may
    /// be gone (ADR-0059): reusing a seq there would sign a second op at a
    /// position peers already hold. Nor at or below what the file a restore
    /// replaced had used, for the same reason (ADR-0079).
    pub(super) fn next_seq_tx(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
    ) -> rusqlite::Result<u64> {
        let stream_blob: Vec<u8> = stream_id.to_vec();
        let device = self.keychain.device_id();
        let device_blob: Vec<u8> = device.to_vec();
        let max: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM ops WHERE stream_id = ? AND device_id = ?",
            params![stream_blob, device_blob],
            |row| row.get(0),
        )?;
        let held = u64::try_from(max).unwrap_or(0);
        let floor = floor_seq(tx, stream_id, &device)?;
        let restored = super::restored::own_floor(tx, stream_id)?;
        Ok(held.max(floor).max(restored).saturating_add(1))
    }

    /// Decode + verify + open the stored envelope for `op_id` back to its
    /// inner-op CBOR, using the keychain. Proves the full seal/unseal cycle;
    /// used by the engine's own tests.
    #[cfg(test)]
    pub(crate) fn open_op_row(&self, db: &Db, op_id: &[u8; 16]) -> Result<Vec<u8>, EngineError> {
        let env = OpLog::get_envelope(db, op_id)?
            .ok_or_else(|| EngineError::NotFound(format!("op {}", hex_short(op_id))))?;
        self.keychain
            .open_op(&env)
            .map_err(|e| EngineError::Invalid(e.to_string()))
    }
}

/// One log slot: the epoch to seal under, the key, the sequence number, and
/// the stamp the op is sealed and folded with.
///
/// Produced only by [`Engine::log_slot`], which is what makes the order the
/// four are taken in unstatable rather than merely documented.
pub(super) struct LogSlot {
    /// Live epoch of the stream, resolved (and possibly minted) before `seq`
    /// was read.
    pub(super) epoch: u32,
    /// The key for `epoch`.
    pub(super) key: StreamKey,
    /// Next `seq` for `(stream, this device)`, read after any mint.
    pub(super) seq: u64,
    /// The op's stamp. Carries `seq`.
    pub(super) lww: LwwStamp,
}

/// Deterministic op-id for a received op, derived from
/// `(stream_id, device_id, seq)`. Two replicas that receive the same op assign
/// it the same op-log primary key, reinforcing the `UNIQUE(stream, device, seq)`
/// idempotence gate.
pub(super) fn remote_op_id(stream_id: &[u8; 16], device_id: &[u8; 16], seq: u64) -> [u8; 16] {
    let mut km = Vec::with_capacity(16 + 16 + 8);
    km.extend_from_slice(stream_id);
    km.extend_from_slice(device_id);
    km.extend_from_slice(&seq.to_be_bytes());
    let bytes = sunrise_crypto::derive_key("sunrise.remote_op_id.v1", &km, 16);
    let mut out = [0u8; 16];
    out.copy_from_slice(&bytes);
    out
}

/// The end of the run of `ops` seqs for `(stream_id, device_id)` starting at
/// `start`, or `start - 1` when `start` itself is absent.
pub(super) fn ops_run_end(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    device_id: &[u8; 16],
    start: i64,
) -> rusqlite::Result<i64> {
    tx.query_row(
        "SELECT CASE
                  WHEN EXISTS (SELECT 1 FROM ops
                               WHERE stream_id = ?1 AND device_id = ?2 AND seq = ?3)
                  THEN (SELECT MIN(o.seq) FROM ops o
                        WHERE o.stream_id = ?1 AND o.device_id = ?2 AND o.seq >= ?3
                          AND NOT EXISTS (SELECT 1 FROM ops n
                                          WHERE n.stream_id = ?1 AND n.device_id = ?2
                                            AND n.seq = o.seq + 1))
                  ELSE ?3 - 1
                END",
        params![&stream_id[..], &device_id[..], start],
        |row| row.get(0),
    )
}

/// Set `sync_cursors(stream_id, device_id)` to the end of the **contiguous**
/// applied prefix — the largest `n` for which every seq `1..=n` from that
/// device on that stream is in the op log.
///
/// A refused op is *not* decided and does not appear here. It was, briefly: an
/// op refused for a revoked sender advanced this past it so the relay would
/// stop resending. That is history, and what replaced it is not a narrower
/// refusal of the op but a refusal of something else. **Nothing below the
/// idempotence gate declines the op itself**: once the op row is in, no refusal
/// removes it, so the cursor counts the op whatever answer it got. Refusals
/// above it return before the transaction opens and leave no op row and no
/// cursor, the half pinned by
/// `crates/sunrise-core/src/engine/tests/revocation_cursor.rs:949#a_stranger_cert_through_apply_remote_is_refused_and_writes_no_cursor`.
///
/// That is a weaker claim than "the apply path does not consult revocation",
/// and deliberately so, because the apply path does consult it — in three
/// places, and the enumeration of record is
/// `docs/01-architecture/threat-model.md:73` rather than this comment, which
/// would otherwise be a fourth copy of a list that has already drifted once.
/// What each consultation settles is key distribution or a register row. The
/// enumeration below names the ones a reader of *this* function has to know
/// about, with exactly what each leaves behind.
///
/// The argument that removed the old behaviour — that advancing made a
/// reversible decision irreversible — is now settled rather than hedged, and
/// settled in its favour. The register really is reversible:
/// `crates/sunrise-core/src/engine/revocation.rs:1460#refold_device_revocations`
/// empties `device_revocations` and rebuilds it on every applied revocation,
/// and what it rebuilds is last-writer-wins rather than `MIN` — the ledger is
/// folded in ascending order at
/// `crates/sunrise-core/src/engine/revocation.rs:1266-1267#refold_device_revocations`
/// so a later row simply overwrites an earlier one, written at
/// `crates/sunrise-core/src/engine/revocation.rs:1334#refold_device_revocations`
/// — precisely so a cut from a slow clock is corrected by revoking again from
/// a healthy device. The rationale for choosing LWW over `MIN` is recorded at
/// `crates/sunrise-core/src/engine/revocation.rs:1555-1561#apply_device_revoke`.
/// Nothing below rests on that, because nothing below un-writes an op row.
///
/// # What the apply path consults, and what that read decides
///
/// The read bound, and not the revocation register. A `DeviceCertPublish`
/// dispatched out of `crates/sunrise-core/src/engine/sync.rs:585#apply_remote_all_unchecked`
/// reaches `crates/sunrise-core/src/engine/oplog.rs#backfill_key_envelopes`,
/// which returns early on a device
/// `crates/sunrise-core/src/engine/revocation.rs:799#is_read_bounded` names —
/// a presence test over `device_read_bounds`, inside the apply transaction, on
/// remote input. [`Engine::is_revoked`] is consulted nowhere on this path: its
/// one non-test caller is the local command at
/// `crates/sunrise-core/src/engine/revocation.rs:357#revoke_device`. ADR-0041
/// (`docs/11-adr/0041-peer-side-revocation-is-a-fold.md`) is where the two
/// tables were split, and the split is why the distinction earns a sentence:
/// the register is a fold and shrinks, `device_read_bounds` never releases a
/// certified device, and the site that hands out keys must not hand them back.
///
/// What that read decides is which stream keys a newly certified device is
/// sealed: on a bounded one it returns early and seals none. What it does
/// *not* decide is whether the op applies. The op row went in at the
/// idempotence gate before the control op was dispatched, the `devices` row is
/// written before the backfill is attempted, and a backfill error is logged rather than
/// raised (`crates/sunrise-core/src/engine/sync.rs:1214-1227#try_control_op`). Not one of
/// those answers skips this function: it runs on the delivery like any other,
/// and the op row it left behind counts toward the prefix like any other.
/// Whether the number this writes actually moves is a question about the seqs
/// *below* that op and never about the answer the op got — see the
/// out-of-order paragraph at the end.
/// `crates/sunrise-core/src/engine/tests/revocation_cursor.rs:417#a_revoked_device_cert_through_apply_remote_seals_no_keys`
/// walks that trace from the envelope down to the early return, and
/// `crates/sunrise-core/src/engine/tests/revocation_cursor.rs:691#a_failed_backfill_is_logged_and_the_cert_delivery_still_applies`
/// holds the backfill-error answer: the error is logged, the cert stands, and
/// this still runs.
///
/// Admission is settled at step b — by the `devices` lookup at
/// `crates/sunrise-core/src/engine/sync.rs:368#apply_remote_all_unchecked`, or, for the
/// `DeviceCertPublish` family that trace delivers, by
/// [`Engine::self_authenticating_signer`] at
/// `crates/sunrise-core/src/engine/sync.rs:374#apply_remote_all_unchecked`, which checks
/// the envelope against the cert it carries because that op is what *creates*
/// the row the lookup reads. In neither case is it settled by the register or
/// by the bound: a revoked device's row is found there like any other and its
/// op is applied like any other. ADR-0034
/// (`docs/11-adr/0034-revocation-bounds-reads-not-writes.md`) is where that
/// was decided — revocation bounds what a device may *read*, not whether what
/// it writes lands.
/// `crates/sunrise-core/src/engine/tests/revocation_cursor.rs:5#a_revoked_devices_ops_still_apply_at_the_replica`
/// holds the admitting half, and
/// `crates/sunrise-core/src/engine/tests/revocation_cursor.rs:949#a_stranger_cert_through_apply_remote_is_refused_and_writes_no_cursor`
/// the refusing one, which never reaches this function at all.
///
/// # Where this sits relative to the op row
///
/// This function decides nothing and refuses nothing: it writes the end of the
/// run already in the log, and all three of its call sites reach it having put
/// the op row in first — `crates/sunrise-core/src/engine/sync.rs:628#apply_remote_all_unchecked`
/// at its step g, past an idempotence gate that returns early when the insert
/// changed no row and released no parked op;
/// `crates/sunrise-core/src/engine/oplog.rs:159#ops_insert_at` at the tail of
/// this device's own emit, after the op-log insert and the outbox enqueue; and
/// `crates/sunrise-core/src/engine/park.rs:190#park_op_as`, after inserting the
/// unapplied row of an op whose kind this build does not know. That last one
/// is why a parked op counts toward the prefix: its row is in `ops` like any
/// other, and this function reads nothing else (issue #320).
///
/// A local emit that fails never reaches this. Three statements before it can
/// fail — the seal at
/// `crates/sunrise-core/src/engine/oplog.rs:140#ops_insert_at`, the
/// `OpLog::insert` error arm at
/// `crates/sunrise-core/src/engine/oplog.rs:140#ops_insert_at`, and the
/// `Outbox::enqueue` at
/// `crates/sunrise-core/src/engine/oplog.rs:152#ops_insert_at` — and
/// `crates/sunrise-core/src/engine/tests/revocation_cursor.rs:815#a_failed_local_emit_leaves_the_cursor_where_it_was`
/// walks the second and the third, inside the transaction rather than after
/// the rollback. The seal is the one it does not walk. Nor could any of them
/// move the number if it did: the prefix is read out of `ops`, never off the
/// op being written, so a row that is not in the log cannot be counted by it.
///
/// # The refusals that do survive
///
/// Two of them belong to revocation, and neither is an op's.
///
/// The first. `crates/sunrise-core/src/engine/sync.rs:912#try_control_op` hands a
/// `device_revoke` to
/// `crates/sunrise-core/src/engine/revocation.rs:1546#apply_device_revoke`,
/// which refuses one naming its own sender — logging
/// `core.device.revoke_refused` with `reason = "self"` — and writes no
/// register row. That event has a second emitter at
/// `crates/sunrise-core/src/engine/revocation.rs:1620-1622#apply_device_revoke`,
/// `reason = "revoked_sender"`: the fold declines to believe the row. A third,
/// `crates/sunrise-core/src/engine/revocation.rs:1601-1604#apply_device_revoke`,
/// `reason = "sender_over_cap"`, drops a pair past its sender's cap.
///
/// What is refused in the first case is a *register write* rather than the
/// delivery: the op row went in before the control op was dispatched, so this
/// still runs afterwards and counts that op toward the prefix like any other.
/// A reader arrives here expecting the opposite, which is why it is named, and
/// why
/// `crates/sunrise-core/src/engine/tests/revocation_cursor.rs:94#a_self_refused_revoke_still_advances_the_cursor`
/// holds both halves — for a delivery at seq 1, where the contiguous prefix is
/// that op alone — and observes the log line rather than assuming it.
///
/// The second, and it is the one keyed on the *sender's* standing that the
/// premise at the top of this comment turns on.
/// `crates/sunrise-core/src/engine/sync.rs:844#try_control_op` does not believe
/// a read-bounded sender's claim that some third device holds a key, logging
/// `core.key.recipient_claim_refused`. The claim is stored with its author, and
/// whoever reads it asks whether the author is bounded: the op row went in at
/// the idempotence gate before the control op was dispatched, this function
/// runs afterwards at step g, and the cursor counts that op exactly like a
/// believed one.
/// `crates/sunrise-core/src/engine/tests/revocation_cursor.rs:273#a_read_bounded_senders_recipient_claim_is_refused_and_the_cursor_counts_the_op`
/// delivers one through `apply_remote_all` — the only route that can see this
/// half at all — and holds all three: the claim not believed, the op row, and
/// the cursor.
///
/// Two further revocation refusals live on the local command path and neither
/// reaches an op or this function: [`Engine::revoke_device`] refuses a
/// self-revocation, and refuses a target with no `devices` row.
///
/// **Refusals outside revocation are a different count, and this paragraph
/// does not bound them.** At least three live on the apply path above:
/// `crates/sunrise-core/src/engine/sync.rs:407-411#apply_remote_all_unchecked` when no key
/// at this `(stream, epoch)` opens the envelope,
/// `crates/sunrise-core/src/engine/sync.rs:488-490#apply_remote_all_unchecked` when the
/// sender's clock is outside the drift window, and
/// `crates/sunrise-core/src/engine/sync.rs:812#try_control_op` when a key
/// envelope names an epoch below the genesis. The first two return an
/// error before the transaction opens, so no op row and no cursor; the third
/// drops a payload with the op row already in, so the op counts toward the
/// prefix exactly like an applied one.
///
/// Nor would resending recover anything **for an op that reached the op log**:
/// its id is derived from `(stream_id, device_id, seq)` by [`remote_op_id`], so
/// a resent op carries the op log's same primary key, collides on insert, and
/// [`Engine::apply_remote_all`] returns at its idempotence gate without
/// re-running materialization or [`Engine::apply_control_op`] at all. That is
/// `crates/sunrise-core/src/engine/tests/apply_remote.rs:35#apply_remote_is_idempotent`
/// for an entity op, and the tail of
/// `crates/sunrise-core/src/engine/tests/revocation_cursor.rs:94#a_self_refused_revoke_still_advances_the_cursor`
/// for a control one, which resends *different* payload bytes under the same
/// `(stream, device, seq)` and observes that the control arm never sees them.
///
/// # Across a re-fold
///
/// The register is derived and non-monotone, so a delivery can retract a
/// decision this replica had already made: applying one `device_revoke` can
/// unwind another, and `core.device.revocation_unwound` is a routine event.
/// **Nothing the fold does reaches this number.** The fold rewrites
/// `device_revocations`; the cursor is a fact about `ops`, and the op whose
/// effect was unwound is still in the log and still counted. This function never
/// lowers it — the `ON CONFLICT` arm below takes a `MAX` — but it does not even
/// try to. The delivery that folded runs this once, for
/// its own `(stream, device)` and at its step g like any other delivery; what
/// no call site triggers is an *extra* run for the devices whose revocations
/// that fold unwound, and none is needed, because their cursors are facts
/// about `ops` that the fold did not touch.
/// `crates/sunrise-core/src/engine/tests/revocation_cursor.rs:1063#a_refold_that_unwinds_a_revocation_moves_no_cursor`
/// pins all of it, including the half that does *not* unwind:
/// `device_read_bounds` keeps the device it bounded, which is the asymmetry
/// `crates/sunrise-core/src/engine/revocation.rs:799#is_read_bounded` exists
/// for.
///
/// A high-water mark would be wrong, and used to be what this wrote. Ops do
/// arrive out of order: a dropped frame followed by a later one leaves the log
/// holding seqs `{1, 3}`. A `MAX` cursor then claims 3, and the relay — which
/// now filters its replay by exactly this number (issue #19) — would skip the
/// frame carrying seq 2 forever. The hole would never be refilled and never be
/// noticed. That is silent data loss produced by the very mechanism meant to
/// prevent it, so the cursor has to mean "I have everything through n", which
/// is also how `CursorEntry.last_applied_seq` is read on the wire.
///
/// That meaning is what bounds every "the cursor advances" above. The run
/// starts at seq 1, or just above a compaction floor (see below), or just above
/// the cursor already stored, which only ever rises, because this function
/// asks for it there —
/// `crates/sunrise-core/src/engine/oplog.rs#upsert_sync_cursor` is where the
/// start is computed;
/// `crates/sunrise-core/src/engine/oplog.rs:1188#ops_run_end` is parameterised
/// on `start` at
/// `crates/sunrise-core/src/engine/oplog.rs:1188#ops_run_end` and hard-codes
/// nothing. So an op delivered with a gap below it is in the log and outside
/// the prefix: with the log holding `{2}` the `ELSE ?3 - 1` arm writes 0, and with
/// it holding `{1, 3}` the run ends at 1. Refused or applied makes no
/// difference to either, which is what
/// `crates/sunrise-core/src/engine/tests/revocation_cursor.rs:569#a_self_refused_revoke_out_of_order_leaves_the_cursor_short`
/// pins.
///
/// # The chain root moves with it
///
/// The same prefix is what ADR-0043's chain root covers, so this is also
/// where `ops.chain_root` is extended over it, one step per op, and where a
/// peer's digest claim the prefix has just reached is checked (see
/// [`super::chain::fold_chain`]). `now_ms` stamps a disagreement found there.
///
/// # Below a compaction floor
///
/// A device's prefix with a compaction floor starts above it rather than at
/// seq 1 (ADR-0059): every seq at or below the floor is covered by the merge
/// state and the floor's chain root, whether or not its row is still in
/// `ops`. With no row above the floor the run ends at the floor itself.
pub(super) fn upsert_sync_cursor(
    tx: &Transaction<'_>,
    stream_id: &[u8; 16],
    device_id: &[u8; 16],
    now_ms: u64,
) -> rusqlite::Result<()> {
    // The run resumes where the stored cursor ends rather than at the floor:
    // the cursor only ever rises (the `MAX` below), so a run that started
    // lower could only end at or below it. Starting at seq 1 every time made
    // each insert walk the device's whole prefix, quadratic in the log.
    let held: Option<i64> = tx
        .query_row(
            "SELECT last_applied_seq FROM sync_cursors WHERE stream_id = ?1 AND device_id = ?2",
            params![&stream_id[..], &device_id[..]],
            |r| r.get(0),
        )
        .optional()?;
    let held = held.and_then(|n| u64::try_from(n).ok()).unwrap_or(0);
    let start = floor_seq(tx, stream_id, device_id)?
        .max(held)
        .saturating_add(1);
    let prefix = ops_run_end(tx, stream_id, device_id, i64::try_from(start).unwrap_or(1))?;
    tx.execute(
        "INSERT INTO sync_cursors (stream_id, device_id, last_applied_seq)
         VALUES (?, ?, ?)
         ON CONFLICT(stream_id, device_id) DO UPDATE SET
            last_applied_seq = MAX(last_applied_seq, excluded.last_applied_seq)",
        params![&stream_id[..], &device_id[..], prefix],
    )?;
    fold_chain(
        tx,
        stream_id,
        device_id,
        u64::try_from(prefix).unwrap_or(0),
        now_ms,
    )
}

#[cfg(test)]
mod frozen_domain {
    use sunrise_crypto_test_vectors::at_rest::REMOTE_OP_ID_VECTORS;

    /// `sunrise.remote_op_id.v1`, anchored to frozen literals.
    ///
    /// Two replicas have to assign a received op the same op-log primary key
    /// without ever exchanging it — that agreement is what makes
    /// `UNIQUE(stream, device, seq)` idempotent *across* devices rather than
    /// only within one. The derivation is never transmitted, so a build that
    /// spelled the context differently, or ordered the three inputs
    /// differently, would store every peer's op under an id no peer agrees
    /// with and notice nothing.
    ///
    /// The expectations are literals in `sunrise-crypto-test-vectors`, which
    /// depends on nothing, so a rename here cannot be absorbed by editing the
    /// test.
    #[test]
    fn remote_op_id_vectors_hold() {
        for v in REMOTE_OP_ID_VECTORS {
            assert_eq!(
                super::remote_op_id(&v.stream_id, &v.device_id, v.seq),
                v.op_id,
                "the sunrise.remote_op_id.v1 derivation drifted at seq {}",
                v.seq
            );
        }
    }
}
