//! The account's key bundle on this replica: what it would publish, what it
//! makes of the one the relay pins, and absorbing one (ADR-0069).
//!
//! The format and its checks are `sunrise_crypto::key_bundle`'s. This module
//! decides the three things that need the vault:
//!
//! - **Whether this device publishes at all**, and what. A device publishes
//!   only while it signs under the identity in force and this replica has not
//!   bounded it, and only the keys it may write under.
//! - **Whether a pinned bundle is one to keep.** It must verify under the
//!   identity in force, or be of one this device was told of and does not know, and its publisher must not be a device this replica
//!   has bounded: a revoked device that pinned a bundle of the epochs it was
//!   cut at is replaced by the next honest publisher.
//! - **Absorbing one**, which is how a device restored from the recovery code
//!   gets its keys once the relay has trimmed the envelopes. Each key is
//!   recorded as delivered by the publisher, so the read bound applies to it
//!   exactly as to an envelope from that device.

use rusqlite::Transaction;
use sunrise_crypto::{decode_key_bundle, BundledKey, KeyBundleError, ManifestEntry};
use sunrise_storage::Db;

use super::{Engine, EngineError};
use crate::bytes::hex_short;
use crate::events::DomainEvent;
use crate::keychain::{AccountKeys, KeySource, KeychainError, GENESIS_EPOCH};

/// The highest epoch a bundle may name. Rotation adds one per revocation, so
/// no account comes near it; it stops a hostile bundle from absorbing an epoch
/// at the top of `u32`, from which `mint_epoch` could never move on.
const MAX_BUNDLE_EPOCH: u32 = 1 << 24;

/// What this replica would publish as the account's key bundle.
#[derive(Debug, Clone)]
pub(crate) struct KeyBundlePlan {
    /// Every key it may write under, and those to read with below them
    /// (`Keychain::account_stream_keys_tx`).
    pub(crate) keys: Vec<BundledKey>,
    /// Their manifest.
    pub(crate) manifest: Vec<ManifestEntry>,
    /// A digest of which keys they are ([`digest_of`]), which the relay stores beside
    /// the pin.
    pub(crate) digest: [u8; 32],
    /// What this replica holds and leaves out.
    left_out: AccountKeys,
}

/// A digest of which keys a bundle has, which the relay stores beside the pin as its
/// `manifest_digest`.
///
/// The manifest in the bundle only counts them, and its format is fixed: `core-v0.2.0`
/// refuses one with a field it does not know. Two bundles with as many keys at each
/// epoch, and not the same ones, are told apart by this. A build that put a digest of
/// the counts there finds this one unknown, and reads the bundle.
fn digest_of(keys: &[BundledKey]) -> [u8; 32] {
    let mut ids: Vec<Vec<u8>> = keys
        .iter()
        .map(|k| {
            let at = [&k.stream_id[..], &k.epoch.to_be_bytes()].concat();
            [&at[..], &sunrise_crypto::stream_key_id(&k.key)].concat()
        })
        .collect();
    ids.sort_unstable();
    let digest = sunrise_crypto::derive_key("sunrise.key_bundle.keys.v1", &ids.concat(), 32);
    digest.try_into().unwrap_or_default()
}

impl KeyBundlePlan {
    fn of(mut ours: AccountKeys) -> Self {
        let keys = std::mem::take(&mut ours.carried);
        let manifest = sunrise_crypto::manifest_of(&keys);
        let digest = digest_of(&keys);
        Self {
            keys,
            manifest,
            digest,
            left_out: ours,
        }
    }

    /// The plan for replacing a bundle this device itself pinned, whose manifest is
    /// `pinned`, where that has keys this one leaves out (issue #1639). `None` where it
    /// may have one that would be lost.
    ///
    /// A manifest only counts. But a device keeps every key it was given, so it holds
    /// all that is in a bundle it made, and knows what each is:
    ///
    /// * One known now only from devices that are cut off is dropped. Nobody else
    ///   replaces this bundle, and no later key would reach the pinned one.
    /// * One said since to go with an account identity this device does not know is
    ///   kept. It is sealed to the identity of this bundle already. A member that lies
    ///   would otherwise have it taken out, and nothing else to restore it from.
    ///
    /// Where a count leaves open which of them the bundle has, it stays.
    pub(crate) fn over_its_own(&self, pinned: &[ManifestEntry]) -> Option<Self> {
        let mut keys = self.keys.clone();
        for p in pinned {
            let at = (p.stream_id, p.epoch);
            let here = |k: &&BundledKey| (k.stream_id, k.epoch) == at;
            let mine = self.keys.iter().filter(here).count();
            if usize::try_from(p.keys).is_ok_and(|n| n <= mine) {
                continue;
            }
            let held = self.left_out.held.get(&at).copied().unwrap_or(0);
            // Fewer than it has where the vault was restored from an older copy.
            if p.keys > held || self.left_out.owed.contains(&at) {
                return None;
            }
            let elsewhere: Vec<_> = self.left_out.of_another.iter().filter(here).collect();
            if !elsewhere.is_empty() && p.keys != held {
                return None;
            }
            keys.extend(elsewhere.into_iter().cloned());
        }
        Some(Self::of(AccountKeys {
            carried: keys,
            ..AccountKeys::default()
        }))
    }
}

/// What this replica makes of the bundle the relay pins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PinnedKeyBundle {
    /// A bundle of this account by a device in good standing here, with its
    /// manifest.
    Valid(Vec<ManifestEntry>),
    /// One this device pinned itself, so every key in it is here.
    Own(Vec<ManifestEntry>),
    /// Not one to keep: malformed, of another identity, forged, or published
    /// by a device this replica has bounded. Named for the log.
    Refused(&'static str),
    /// Sealed to an account identity this device does not know, and a member says
    /// that keys here go with that one (`KeyEnvelopePayload::identity`). It cannot be
    /// checked, and is probably the account's, so it is left where it is.
    OfANextIdentity,
}

/// What absorbing a key bundle did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyBundleApplied {
    /// Keys this replica did not hold before.
    pub absorbed: usize,
    /// Keys the bundle carried in all.
    pub carried: usize,
}

fn refusal(e: &KeyBundleError) -> &'static str {
    match e {
        KeyBundleError::Malformed(_) => "malformed",
        KeyBundleError::OtherIdentity => "other_identity",
        KeyBundleError::ForeignSigner => "foreign_signer",
        KeyBundleError::BadSignature => "bad_signature",
        KeyBundleError::Open => "does_not_open",
    }
}

impl Engine {
    /// Whether this device signs under the identity in force and is not revoked
    /// or read-bounded here.
    pub(super) fn may_publish_keys(&self, tx: &Transaction<'_>) -> rusqlite::Result<bool> {
        let me = self.keychain.device_id();
        Ok(
            self.current_identity(tx)?.identity_id == self.keychain.identity_id()
                && !self.is_revoked(tx, &me)?
                && !self.is_read_bounded(tx, &me)?,
        )
    }

    /// The key bundle this replica would publish, or `None` when it must not
    /// publish one: it no longer signs under the identity in force, or this
    /// replica holds it as revoked or read-bounded.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn key_bundle_plan(
        &self,
        db: &mut Db,
    ) -> Result<Option<KeyBundlePlan>, EngineError> {
        let keys = db.with_tx(|tx| {
            if !self.may_publish_keys(tx)? {
                return Ok(None);
            }
            self.keychain
                .account_stream_keys_tx(tx, &self.known_identities(tx)?)
                .map(Some)
                .map_err(crate::keychain::sqlite_from)
        })?;
        Ok(keys
            .filter(|k| !k.carried.is_empty())
            .map(KeyBundlePlan::of))
    }

    /// Seal `plan` into a key bundle signed by this device.
    ///
    /// # Errors
    /// [`EngineError::Keychain`].
    pub(crate) fn seal_key_bundle(&self, plan: &KeyBundlePlan) -> Result<Vec<u8>, EngineError> {
        self.keychain
            .seal_key_bundle(&plan.keys, self.clock.now_ms(), self.rng.as_ref())
            .map_err(|e| EngineError::Keychain(e.to_string()))
    }

    /// Judge the bundle the relay pins, without opening it: any device can,
    /// since the manifest and the signature are cleartext.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn judge_pinned_key_bundle(
        &self,
        db: &Db,
        bytes: &[u8],
    ) -> Result<PinnedKeyBundle, EngineError> {
        let bundle = match decode_key_bundle(bytes) {
            Ok(b) => b,
            Err(e) => return Ok(PinnedKeyBundle::Refused(refusal(&e))),
        };
        let verified = match self.keychain.verify_key_bundle(&bundle) {
            Ok(v) => v,
            Err(KeychainError::KeyBundle(KeyBundleError::OtherIdentity))
                if self.is_a_next_identity(db.conn(), &bundle.header().identity_id)? =>
            {
                return Ok(PinnedKeyBundle::OfANextIdentity);
            }
            Err(KeychainError::KeyBundle(e)) => return Ok(PinnedKeyBundle::Refused(refusal(&e))),
            Err(e) => return Err(EngineError::Keychain(e.to_string())),
        };
        let publisher = verified.signer().body.device_id;
        if self.is_revoked(db.conn(), &publisher)? || self.is_read_bounded(db.conn(), &publisher)? {
            return Ok(PinnedKeyBundle::Refused("publisher_bounded"));
        }
        let manifest = verified.header().manifest.clone();
        Ok(if publisher == self.keychain.device_id() {
            PinnedKeyBundle::Own(manifest)
        } else {
            PinnedKeyBundle::Valid(manifest)
        })
    }

    /// Absorb a key bundle: verify it under the identity in force, open it
    /// with `ID_D_priv`, and store every key, crediting each to the
    /// publisher. Ops parked for a key that arrived are drained.
    ///
    /// # Errors
    /// [`EngineError::Invalid`] for a bundle that is malformed, of another
    /// identity, forged, or does not open; [`EngineError::Keychain`] on a
    /// device that holds no `ID_D_priv`; storage failures.
    pub(crate) fn apply_key_bundle(
        &self,
        db: &mut Db,
        bytes: &[u8],
    ) -> Result<(KeyBundleApplied, Vec<DomainEvent>), EngineError> {
        let invalid = |e: KeyBundleError| EngineError::Invalid(format!("key bundle: {e}"));
        let bundle = decode_key_bundle(bytes).map_err(invalid)?;
        let verified = match self.keychain.verify_key_bundle(&bundle) {
            Ok(v) => v,
            Err(KeychainError::KeyBundle(e)) => return Err(invalid(e)),
            Err(e) => return Err(EngineError::Keychain(e.to_string())),
        };
        let keys = match self.keychain.open_key_bundle(&verified) {
            Ok(k) => k,
            Err(KeychainError::KeyBundle(e)) => return Err(invalid(e)),
            Err(e) => return Err(EngineError::Keychain(e.to_string())),
        };
        if keys.iter().any(|k| k.epoch > MAX_BUNDLE_EPOCH) {
            return Err(EngineError::Invalid(
                "key bundle: an epoch is out of range".to_owned(),
            ));
        }
        let carried = keys.len();
        // A build before #1550 could store, and so publish, a key below the
        // genesis epoch. It opens nothing of the account's; the rest of the
        // bundle is still what restores it.
        let keys: Vec<_> = keys
            .into_iter()
            .filter(|k| k.epoch >= GENESIS_EPOCH)
            .collect();
        let publisher = verified.signer().body.device_id;
        let now_ms = self.clock.now_ms();
        let learned: Vec<([u8; 16], u32)> = db.with_tx(|tx| {
            let mut learned = Vec::new();
            for k in &keys {
                if self.keychain.absorb_stream_key(
                    tx,
                    &k.stream_id,
                    k.epoch,
                    &k.key,
                    KeySource::Bundle { publisher },
                    self.rng.as_ref(),
                    now_ms,
                )? {
                    learned.push((k.stream_id, k.epoch));
                }
                // It is sealed to this identity, whoever else the publisher sealed it
                // to. Where that turns out to have been replaced to shut a device out,
                // nothing is written under it.
                self.keychain.record_bundled_identity(tx, k, &publisher)?;
            }
            // A restored device that holds `ID_S_priv` re-seals any epoch it
            // now holds and a re-seal request names, as it would on learning
            // the key from an envelope.
            let mut streams: Vec<[u8; 16]> = learned.iter().map(|(s, _)| *s).collect();
            streams.sort_unstable();
            streams.dedup();
            for stream_id in &streams {
                self.backfill_share_grants(tx, stream_id, now_ms)?;
            }
            Ok(learned)
        })?;
        let mut events = Vec::new();
        for (stream, epoch) in &learned {
            events.extend(self.drain_deferred(db, stream, *epoch)?);
        }
        tracing::info!(
            ev = "core.key_bundle.applied",
            sender_h = hex_short(&publisher),
            n_total = carried as u64,
            n_imported = learned.len() as u64,
            "the account's key bundle was opened under the identity key and its keys stored"
        );
        Ok((
            KeyBundleApplied {
                absorbed: learned.len(),
                carried,
            },
            events,
        ))
    }
}
