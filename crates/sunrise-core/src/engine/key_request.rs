//! A device that lacks a Stream key asks for it again (ADR-0088).
//!
//! A key made while a device was away reaches it as a `key_envelope`, and the relay
//! drops those with every other op. The Stream's snapshot record is then sealed under a
//! key the device was sent and never got, and nobody seals it to the device twice. So
//! the device says which keys it lacks, and the others answer as they answer its
//! certificate: with no key that would not get it.
//!
//! Both sides count. Neither a relay that holds the answers back nor a member that asks
//! for what it has makes more than a few envelopes of it.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{params, OptionalExtension, Transaction};
use sunrise_storage::Db;

use super::oplog::BackfillScope;
use super::{Engine, EngineError};
use crate::bytes::{hex_short, to16};
use crate::control_op::{DeviceKeyRequestPayload, WantedKey, MAX_WANTED_KEYS};
use crate::inner_op::InnerOp;
use crate::keychain::GENESIS_EPOCH;

/// `(stream_id, epoch)`.
type At = ([u8; 16], u32);

/// The keys found lacking, each with how many this device held at that epoch then.
pub(super) type Lacked = BTreeMap<At, usize>;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// How often one key is asked for, and how often one device is answered with it. Each
/// wait is twice the one before, from a day on, so the last comes after four months.
const MAX_REQUESTS: u32 = 8;

/// How many keys this device asks for in a day. A member can park ops here at as many
/// epochs as it likes.
const MAX_WANTED_A_DAY: usize = 256;

/// How long an op waits for its key before the key is asked for. The envelope is often
/// right behind it.
const PARKED_FOR_MS: u64 = 10 * 60 * 1000;

impl Engine {
    /// Remember that a member's record needs a key at `at`, where this device holds
    /// `held` that do not open it.
    pub(crate) fn note_lacked(&self, at: At, held: usize) {
        let mut lacked = self.lacked.lock();
        if lacked.len() < MAX_WANTED_A_DAY {
            lacked.insert(at, held);
        }
    }

    /// Whether a record was found to need a key since the last
    /// [`Self::request_missing_keys`].
    pub(crate) fn lacks_keys(&self) -> bool {
        !self.lacked.lock().is_empty()
    }

    /// Ask the other devices for the keys this one lacks, and return how many.
    ///
    /// Those are the ones a snapshot record needs, and the ones ops have waited for
    /// since [`PARKED_FOR_MS`]. The caller has read what the relay has of the
    /// vault-meta stream, where they would have come.
    ///
    /// The request goes under the vault-meta genesis. The present key may be what is
    /// lacking, and one below it can be one only this device was given. A removed device
    /// reads it, and learns which epochs this device lacks. It cannot write one for
    /// another device, because the envelope is signed.
    ///
    /// # Errors
    /// Storage failures.
    pub(crate) fn request_missing_keys(&self, db: &mut Db) -> Result<usize, EngineError> {
        let lacked = std::mem::take(&mut *self.lacked.lock());
        let now_ms = self.clock.now_ms();
        let asked = db.with_tx(|tx| {
            let me = self.keychain.device_id();
            if self.is_revoked(tx, &me)? || self.is_read_bounded(tx, &me)? {
                return Ok(0);
            }
            let held = |(stream, epoch): &At| self.keychain.stream_keys_at(stream, *epoch).len();
            let mut wanted: Vec<At> = lacked
                .iter()
                .filter(|(at, had)| held(at) == **had)
                .map(|(at, _)| *at)
                .collect();
            for at in parked_for(tx, now_ms.saturating_sub(PARKED_FOR_MS))? {
                if held(&at) == 0 && !wanted.contains(&at) {
                    wanted.push(at);
                }
            }
            let mut left = MAX_WANTED_A_DAY.saturating_sub(asked_since(tx, &me, now_ms)?);
            let mut keys = Vec::new();
            for at in wanted {
                if left == 0 {
                    break;
                }
                if at.1 >= GENESIS_EPOCH && is_due(tx, &me, at, now_ms)? {
                    note_request(tx, &me, at, now_ms)?;
                    keys.push(WantedKey {
                        stream_id: at.0,
                        epoch: at.1,
                    });
                    left -= 1;
                }
            }
            if keys.is_empty() {
                return Ok(0);
            }
            let seal_under = self.revocation_key(tx, now_ms)?;
            for keys in keys.chunks(MAX_WANTED_KEYS) {
                let op = InnerOp::DeviceKeyRequest(DeviceKeyRequestPayload {
                    keys: keys.to_vec(),
                    unknown: sunrise_domain::Unknowns::new(),
                });
                self.emit_control_op(tx, &op, now_ms, Some(&seal_under))?;
            }
            Ok(keys.len())
        })?;
        if asked > 0 {
            tracing::info!(
                ev = "core.key.requested",
                n_total = asked,
                "this device lacks keys the account has, and asked the other devices for them"
            );
        }
        Ok(asked)
    }

    /// Seal to `sender` the keys it asks for, where its certificate would get it them
    /// ([`BackfillScope::Asked`]).
    pub(super) fn answer_key_request(
        &self,
        tx: &Transaction<'_>,
        p: &DeviceKeyRequestPayload,
        sender: &[u8; 16],
        now_ms: u64,
    ) -> rusqlite::Result<()> {
        let mut asked = BTreeSet::new();
        for k in p.keys.iter().take(MAX_WANTED_KEYS) {
            let at = (k.stream_id, k.epoch);
            // First what this device has, so that asking for the rest costs nothing.
            if !self.keychain.stream_keys_at(&at.0, at.1).is_empty()
                && is_due(tx, sender, at, now_ms)?
            {
                asked.insert(at);
            }
        }
        let public: Option<Vec<u8>> = tx
            .query_row(
                "SELECT d_d_pub FROM devices WHERE device_id = ?1",
                [&sender[..]],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        let Some(public) = public.and_then(|p| <[u8; 32]>::try_from(p).ok()) else {
            return Ok(());
        };
        if asked.is_empty() || self.is_revoked(tx, &self.keychain.device_id())? {
            return Ok(());
        }
        let scope = BackfillScope::Asked(&asked);
        let sent = self.backfill_key_envelopes(tx, sender, &public, now_ms, scope)?;
        tracing::info!(
            ev = "core.key.request_answered",
            subject_h = hex_short(sender),
            n_total = sent,
            n_wanted = p.keys.len(),
            "a device asked for keys it lacks"
        );
        Ok(())
    }
}

/// Whether `device` may ask for, or be answered with, the key at `at` now. A clock set
/// back does not make it wait: the count is what ends it.
fn is_due(tx: &Transaction<'_>, device: &[u8; 16], at: At, now_ms: u64) -> rusqlite::Result<bool> {
    let row: Option<(u32, u64)> = tx
        .query_row(
            "SELECT n, last_ms FROM key_requests
             WHERE device_id = ?1 AND stream_id = ?2 AND epoch = ?3",
            params![&device[..], &at.0[..], at.1],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    Ok(row.is_none_or(|(n, last)| {
        n < MAX_REQUESTS && (now_ms < last || now_ms - last >= DAY_MS << n.saturating_sub(1))
    }))
}

/// Count one more request of `device` for the key at `at`, or one more answer to it.
pub(super) fn note_request(
    tx: &Transaction<'_>,
    device: &[u8; 16],
    at: At,
    now_ms: u64,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT INTO key_requests (device_id, stream_id, epoch, n, last_ms)
         VALUES (?1, ?2, ?3, 1, ?4)
         ON CONFLICT DO UPDATE SET n = n + 1, last_ms = excluded.last_ms",
        params![&device[..], &at.0[..], at.1, now_ms],
    )?;
    Ok(())
}

/// How many keys `me` asked for in the day before `now_ms`.
fn asked_since(tx: &Transaction<'_>, me: &[u8; 16], now_ms: u64) -> rusqlite::Result<usize> {
    let since = now_ms.saturating_sub(DAY_MS);
    let n: i64 = tx.query_row(
        "SELECT count(*) FROM key_requests WHERE device_id = ?1 AND last_ms > ?2",
        params![&me[..], since],
        |r| r.get(0),
    )?;
    Ok(usize::try_from(n).unwrap_or(usize::MAX))
}

/// The epochs ops have waited for since `since_ms`, the vault-meta stream's first and
/// then the lowest: whoever parks ops at made-up epochs has to make them higher.
fn parked_for(tx: &Transaction<'_>, since_ms: u64) -> rusqlite::Result<Vec<At>> {
    let mut stmt = tx.prepare(
        "SELECT stream_id, epoch FROM deferred_ops GROUP BY stream_id, epoch
         HAVING MIN(received_at_ms) <= ?1
         ORDER BY stream_id != zeroblob(16), epoch, stream_id",
    )?;
    let rows = stmt
        .query_map([since_ms], |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(stream, epoch)| Some((to16(&stream)?, epoch)))
        .collect())
}
