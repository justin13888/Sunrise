//! What a pairing grant and a key bundle say of their keys (issue #1614, ADR-0041
//! §Decision 4).
//!
//! A `key_envelope` names what its key comes after and goes with
//! (`super::early`, `super::other_identity`). A grant carries keys too, so its
//! sponsor says of each what it was told and lacks. The joiner lacks the same, and
//! takes it as the sponsor's word.

use std::collections::BTreeMap;

use rusqlite::{params, OptionalExtension, Transaction};
use sunrise_crypto::{stream_key_id, StreamKey, STREAM_KEY_ID_LEN};
use sunrise_pairing::{GrantedKeys, KeyStatement, KeyStatements, ToldIdentity, ToldRevocation};

use super::other_identity::{KnownIdentities, NEXT_IDENTITY};
use super::predicates::GAVE_IT_SILENTLY;
use super::rows::{insert_identity_name, insert_origin_row};
use super::{KeySource, Keychain, PairingStreamKeys};
use crate::bytes::to16;
use crate::control_op::KnownRevocation;

/// What one key is said to come after and go with, for keys of which the same is said.
type Said = (Vec<KnownRevocation>, Option<([u8; 16], Option<[u8; 16]>)>);

impl Keychain {
    /// What the grant with `keys` says of them.
    ///
    /// Only what this device lacks itself. The revocations it has travel as its read
    /// bounds, and the identity it is under is the one the offer names.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn granted_statements_tx(
        &self,
        tx: &Transaction<'_>,
        known: &KnownIdentities,
        keys: &PairingStreamKeys,
    ) -> rusqlite::Result<KeyStatements> {
        let mut told: Vec<(Said, KeyStatement)> = Vec::new();
        let mut bundled: BTreeMap<_, GrantedKeys> = BTreeMap::new();
        for (stream, epochs) in keys {
            for (&epoch, key) in epochs {
                let key_id = stream_key_id(&StreamKey::from_bytes(*key));
                let named = (*stream, epoch, key_id);
                if let Some(publisher) = Self::left_to_its_publisher_tx(tx, named)? {
                    let of = bundled.entry(publisher).or_default();
                    of.entry(*stream).or_default().insert(epoch);
                }
                let after = Self::told_revocations_tx(tx, named)?;
                let identity = Self::of_another_identity_tx(tx, known, Some(named))?
                    .remove(&named)
                    .map(|id| {
                        // The zero bytes are the maker's, so they need its name.
                        let maker = (id == NEXT_IDENTITY)
                            .then(|| self.key_maker_tx(tx, stream, epoch, key_id))
                            .transpose()?
                            .flatten();
                        Ok::<_, rusqlite::Error>((id, maker))
                    })
                    .transpose()?;
                if after.is_empty() && identity.is_none() {
                    continue;
                }
                let said = (after, identity);
                let same = told.iter().position(|(s, _)| *s == said);
                let at = same.unwrap_or_else(|| {
                    let statement = statement(&said);
                    told.push((said, statement));
                    told.len() - 1
                });
                told[at].1.keys.entry(*stream).or_default().insert(epoch);
            }
        }
        Ok(KeyStatements {
            named_by: self.device_id,
            told: told.into_iter().map(|(_, statement)| statement).collect(),
            bundled,
        })
    }

    /// The device whose key bundle this one has the key from, where a certificate is to
    /// be left to that device: a bundle says nothing of what its keys come after, and its
    /// publisher answers the same certificate and knows (`Self::is_early_tx`).
    ///
    /// It ends once the publisher says something of the key in an envelope, which names
    /// that, and once this device itself removes the publisher. What another device says
    /// does not end it, its revocation of the publisher included. That can be a removed
    /// one, which this device was not told of and which wants the key.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn left_to_its_publisher_tx(
        tx: &Transaction<'_>,
        (stream_id, epoch, key_id): ([u8; 16], u32, [u8; STREAM_KEY_ID_LEN]),
    ) -> rusqlite::Result<Option<[u8; 16]>> {
        let publisher: Option<Vec<u8>> = tx
            .query_row(
                &format!(
                    "SELECT p.named_by FROM stream_keys k JOIN stream_key_holders p ON {GAVE_IT_SILENTLY}
                     WHERE k.source = 'bundle'
                       AND k.stream_id = ?1 AND k.epoch = ?2 AND k.key_id = ?3
                     ORDER BY p.named_by LIMIT 1"
                ),
                params![&stream_id[..], epoch, &key_id[..]],
                |r| r.get(0),
            )
            .optional()?;
        Ok(publisher.as_deref().and_then(to16))
    }

    /// Record what the grant with `keys` says of them, as the sponsor's word.
    /// `identity` is the one the offer named.
    ///
    /// A key the sponsor said nothing else of goes with the identity it paired this
    /// device under: every key in its hands is sealed to that one in its key bundle. So
    /// where that identity turns out to have been replaced to shut a device out, this
    /// device stops writing under the key.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn record_granted_statements(
        tx: &Transaction<'_>,
        keys: &PairingStreamKeys,
        said: &KeyStatements,
        identity: &[u8; 16],
    ) -> rusqlite::Result<()> {
        let mut ids: BTreeMap<([u8; 16], u32), [u8; STREAM_KEY_ID_LEN]> = BTreeMap::new();
        for (stream, epochs) in keys {
            for (epoch, key) in epochs {
                let id = stream_key_id(&StreamKey::from_bytes(*key));
                ids.insert((*stream, *epoch), id);
            }
        }
        let mut under_ours = ids.clone();
        for one in &said.told {
            let after: Vec<KnownRevocation> = one.after.iter().map(known).collect();
            for (stream, epochs) in &one.keys {
                for epoch in epochs {
                    // One the grant has no key for says nothing of any.
                    let Some(key_id) = ids.get(&(*stream, *epoch)) else {
                        continue;
                    };
                    let key = (stream, *epoch, &key_id[..]);
                    Self::insert_known_revocations(tx, key, &after, &said.named_by)?;
                    for i in &one.goes_with {
                        insert_identity_name(tx, key, &said.named_by, &i.identity_id)?;
                        if let Some(maker) = &i.made_by {
                            insert_origin_row(tx, key, maker, &said.named_by, 0)?;
                        }
                        under_ours.remove(&(*stream, *epoch));
                    }
                }
            }
        }
        for ((stream, epoch), key_id) in under_ours {
            let key = (&stream, epoch, &key_id[..]);
            insert_identity_name(tx, key, &said.named_by, identity)?;
        }
        Ok(())
    }
}

/// Where a joiner is to say it has the granted key at `(stream, epoch)` from.
pub(crate) fn granted_source(
    said: Option<&KeyStatements>,
    stream: &[u8; 16],
    epoch: u32,
) -> KeySource {
    let publisher = said.and_then(|said| said.publisher_of(stream, epoch));
    publisher.map_or(KeySource::Pairing, |publisher| KeySource::Bundle {
        publisher,
    })
}

fn statement((after, identity): &Said) -> KeyStatement {
    KeyStatement {
        keys: BTreeMap::new(),
        after: after
            .iter()
            .map(|r| ToldRevocation {
                device_id: r.device_id,
                revoked_by: r.revoked_by,
                hlc_ms: r.hlc_ms,
                hlc_logical: r.hlc_logical,
                by_identity: r.by_identity,
            })
            .collect(),
        goes_with: identity
            .iter()
            .map(|(identity_id, made_by)| ToldIdentity {
                identity_id: *identity_id,
                made_by: *made_by,
            })
            .collect(),
    }
}

const fn known(r: &ToldRevocation) -> KnownRevocation {
    KnownRevocation {
        device_id: r.device_id,
        revoked_by: r.revoked_by,
        hlc_ms: r.hlc_ms,
        hlc_logical: r.hlc_logical,
        by_identity: r.by_identity,
    }
}
