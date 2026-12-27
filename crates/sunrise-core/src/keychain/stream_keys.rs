//! The Stream keys this device holds: the cache, the live epoch, and minting.

use crate::config::Rng;
use rusqlite::{params, OptionalExtension};
use sunrise_crypto::blake3_kdf::derive_key_32;
use sunrise_crypto::{unwrap_stream_key, StreamKey};
use sunrise_domain::PRIVATE_DOMAIN_BYTES;
use sunrise_storage::backup::replaced::ReplacedKey;
use sunrise_storage::Db;
use zeroize::Zeroize;

#[cfg(test)]
use super::legacy::{legacy_derived_stream_key, LEGACY_EPOCH};
use super::predicates::{
    COUNTED_KEY, GRANTED, HELD_BY_A_CUT_OFF_DEVICE, KNOWN_ORIGIN, WRITABLE_KEY,
};
use super::rows::{insert_replaced_key, insert_stream_key_row};
use super::{
    keychain_row_error, to16, KeySource, Keychain, KeychainError, RotationSet, GENESIS_EPOCH,
    MAX_EPOCH_LEAP, META_GENESIS_CONTEXT,
};

impl Keychain {
    pub(super) fn load_cache(&self, db: &Db) -> Result<(), KeychainError> {
        let mut stmt = db
            .conn()
            // Oldest first, the order the recovery blob hands them on in
            // (`Keychain::preferred_wrap_tx`).
            .prepare("SELECT stream_id, epoch, wrapped FROM stream_keys ORDER BY rowid")?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut cache = self.cache.lock();
        for (stream_id, epoch, wrapped) in rows {
            // A row whose id is not 16 bytes is skipped for the same reason an
            // unopenable wrap is: it is one corrupt row, not a lost vault. It
            // is *not* zero-padded into `[0u8; 16]`, which is the vault-meta
            // stream and would file a stranger's key against it.
            let Some(stream_id) = to16(&stream_id) else {
                continue;
            };
            // A negative or out-of-`u32` epoch is skipped rather than clamped.
            // `unwrap_or(0)` filed the key at epoch 0 — a real slot on a real
            // stream — which is worse than dropping it: the row was not
            // skipped, it was *misfiled*, and a key filed at the wrong epoch
            // opens nothing while looking like a key that does.
            let Ok(epoch) = u32::try_from(epoch) else {
                continue;
            };
            // **A documented fail-open.** A row whose wrap does not open under
            // this root is skipped, not raised: the rest of the vault still
            // works, and refusing to open the whole keychain over one
            // unreadable row would turn a corrupt byte into a lost vault. The
            // cost is that this and "this device never received that key" are
            // the same outcome *in the cache* — which is why
            // `current_stream_key_tx` now tells them apart at the one point of
            // use where the difference decides something.
            if let Ok(key) = unwrap_stream_key(&self.vault_root, &wrapped, &stream_id, epoch) {
                cache.entry((stream_id, epoch)).or_default().push(key);
            }
        }
        Ok(())
    }

    /// [`Self::load_cache`] over a table a test has damaged, as the next open
    /// would do it.
    #[cfg(test)]
    pub(crate) fn reload_cache_for_test(&self, db: &Db) {
        self.cache.lock().clear();
        self.load_cache(db).unwrap();
    }

    /// **Every** `(stream_id, epoch)` this device holds a key for.
    ///
    /// It used to be `MAX(epoch)` per stream, and the reasoning recorded
    /// alongside it was that older epochs had already travelled in the new
    /// device's `PairingPayload`. That holds only when a device pairs and is
    /// certified in one uninterrupted step. A rotation between the two — and
    /// one is minted whenever a Stream is created, which is an ordinary event
    /// rather than a rare one — left the device with the payload's epochs and
    /// the current one, and a permanent hole where the epochs in between should
    /// have been. Ops sealed under those parked in `deferred_ops` until
    /// `engine::deferred::DEFERRED_TTL_MS` dropped them, and nothing surfaced
    /// it: it presents as "some items from around when I set up this device
    /// never arrived". That was
    /// [#107](https://github.com/justin13888/Sunrise/issues/107).
    ///
    /// The cost of the wider set is real and is bounded twice over.
    /// `stream_key_holders` (migration 0068) records who has been sent
    /// which key, so each one is sealed to a given device **at
    /// most once per replica** however many certs it republishes — the `S x E x
    /// D` figure is the worst case of a first backfill, not a recurring one.
    /// And the epochs a replica holds are the epochs that stream has ever had
    /// on it, which grows only by rotation.
    ///
    /// A tempting third bound was rejected: deriving the set from the epochs
    /// still referenced by parked `deferred_ops`. Those rows live on the
    /// replica running the backfill and describe what *it* could not open — a
    /// replica that has been online throughout has none, and the device that
    /// actually needs the keys is the one whose state nobody here can see. It
    /// bounds the wrong replica's ignorance.
    ///
    /// Read from `stream_keys` rather than the in-memory cache so that a key
    /// absorbed inside the caller's own open transaction is included: the cache
    /// is loaded at open and refreshed on absorption, and a backfill running in
    /// the same transaction as the absorption that provoked it would otherwise
    /// miss exactly the epoch it was called about.
    ///
    /// A key held below the genesis epoch is left out: an older build could store
    /// one, and passing it on would be passing on a key somebody made up.
    ///
    /// Sorted so that two devices running the same backfill emit the same
    /// envelopes in the same order, which keeps a diff of two vaults' op logs
    /// readable.
    pub(crate) fn held_epochs_tx(
        tx: &rusqlite::Transaction<'_>,
    ) -> rusqlite::Result<Vec<([u8; 16], u32)>> {
        let mut stmt = tx.prepare(
            "SELECT DISTINCT stream_id, epoch FROM stream_keys WHERE epoch >= ?
             ORDER BY stream_id, epoch",
        )?;
        let rows = stmt
            .query_map([GENESIS_EPOCH], |r| {
                Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, i64>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        // **A documented fail-open.** A `stream_keys` row whose id is not 16
        // bytes, or whose epoch is outside `u32`, is dropped from the set this
        // returns — which is the set `backfill_key_envelopes` seals to a newly
        // certified device, so the device is never sent that `(stream, epoch)`
        // and its ops park until the deferred TTL drops them. That is #107's
        // failure mode arriving from a different direction.
        //
        // Left open, because the alternative is worse in the direction that
        // matters here. This runs on the *sender's* side of an admission, and a
        // hard error would refuse to backfill any of a newly paired device's
        // keys because one unrelated row in the table is malformed — turning a
        // corrupt byte on one stream into a device that can read nothing. The
        // rows that are skipped are rows this device cannot use either:
        // `current_epoch_tx` now refuses the same epoch and
        // `current_stream_key_tx` refuses the same wrap, so the stream is
        // already loudly broken locally and the peer's silence about it is not
        // what a reader will notice first.
        Ok(rows
            .into_iter()
            .filter_map(|(sid, epoch)| Some((to16(&sid)?, u32::try_from(epoch).ok()?)))
            .collect())
    }

    /// Every key this device holds at `(stream_id, epoch)`.
    ///
    /// Plural because two devices can mint the same epoch concurrently and both
    /// keys are retained; the AEAD tag decides which one actually opens an op.
    /// Losing one to a last-writer-wins on the minting op would lose every op
    /// sealed under it.
    ///
    /// # This is infallible on purpose, and what that costs
    ///
    /// An empty result is "no key here", and it does not distinguish "this
    /// device never received one" from "`load_cache` had a row and could not
    /// open it". That is a **documented fail-open**: the caller is the deferral
    /// path, which parks an op it cannot open and retries it after every
    /// absorbed key, and parking is the right answer for the common case by a
    /// very large margin — a `key_envelope` that has not arrived yet is
    /// ordinary and self-resolving.
    ///
    /// The case where the difference decides something is the *live* key at the
    /// *current* epoch, because there the answer decides whether to mint. That
    /// is [`Self::current_stream_key_tx`], which reads the row rather than this
    /// cache and now raises rather than reporting an absence.
    #[must_use]
    pub fn stream_keys_at(&self, stream_id: &[u8; 16], epoch: u32) -> Vec<StreamKey> {
        let cached: Vec<StreamKey> = self
            .cache
            .lock()
            .get(&(*stream_id, epoch))
            .cloned()
            .unwrap_or_default();
        #[cfg(test)]
        if self.test_derived_keys && cached.is_empty() {
            return vec![legacy_derived_stream_key(
                &self.vault_root,
                stream_id,
                epoch,
            )];
        }
        cached
    }

    /// The live epoch for `stream_id`: the one this device seals its own writes
    /// under, read from the table inside `tx`.
    ///
    /// It is the counted epoch (`Self::counted_epoch_tx`), and only while no
    /// read-bounded device is known to hold one of the account's keys there
    /// (ADR-0041 §Decision 4). Otherwise the answer is `None` and the next
    /// write mints the epoch above. It is never a lower epoch: the one above
    /// exists because a rotation superseded those below, and a device an
    /// earlier revocation cut held them.
    ///
    /// Such a key was minted by a device that had not heard of the
    /// revocation, or before it. Whoever knows both rotates, so the epoch that
    /// ends up live is one minted by a device that knew every cut the others
    /// know. A key only a cut-off device sent decides nothing here: it does
    /// not supersede an epoch and does not cost one.
    ///
    /// While any device is cut off, one of the keys there must also be one whose
    /// holders this device was told of (`KNOWN_ORIGIN`). `core-v0.2.0` passes
    /// on what a cut-off device planted there as its own.
    ///
    /// The bound is read here, at the moment of choosing, and not when the
    /// key arrived, so a revocation applied after the envelope still takes
    /// effect. It is `device_read_bounds`, the engine's per-replica ratchet,
    /// for the reason every key-distribution site reads it: the class to keep
    /// out is the devices whose reads are bounded, and an unwound device is
    /// in it while the register has stopped naming it.
    ///
    /// The vault-meta stream answers the same way. What an op of the engine's
    /// own is sealed under there is `Self::control_key_tx`.
    ///
    /// # Errors
    /// SQLite failure.
    pub fn current_epoch_tx(
        &self,
        tx: &rusqlite::Transaction<'_>,
        stream_id: &[u8; 16],
    ) -> rusqlite::Result<Option<u32>> {
        let Some(epoch) = self.counted_epoch_tx(tx, stream_id)? else {
            return Ok(None);
        };
        #[cfg(test)]
        if self.is_older_build() {
            let writable = super::older_build::WRITABLE;
            let writable = Self::any_key_tx(tx, stream_id, epoch, writable)?;
            return Ok(writable.then_some(epoch));
        }
        let ours = |filter| format!("{COUNTED_KEY} AND {filter}");
        let held = Self::any_key_tx(tx, stream_id, epoch, &ours(HELD_BY_A_CUT_OFF_DEVICE))?;
        let live = !held && Self::any_key_tx(tx, stream_id, epoch, &ours(WRITABLE_KEY))?;
        Ok(live.then_some(epoch))
    }

    /// Whether this device could not write to `stream_id` without a mint, and
    /// only because nobody has said who holds the key it was granted there.
    ///
    /// That is a device just paired. Whoever gave the grant holds the same keys
    /// and passes them on where they are missing. If this one did, and minted
    /// for it, each pairing would cost every Stream an epoch.
    pub(crate) fn is_only_granted_tx(
        &self,
        tx: &rusqlite::Transaction<'_>,
        stream_id: &[u8; 16],
    ) -> rusqlite::Result<bool> {
        if self.current_epoch_tx(tx, stream_id)?.is_some() {
            return Ok(false);
        }
        let Some(epoch) = self.counted_epoch_tx(tx, stream_id)? else {
            return Ok(false);
        };
        let ours = |filter| format!("{COUNTED_KEY} AND {filter}");
        let held = Self::any_key_tx(tx, stream_id, epoch, &ours(HELD_BY_A_CUT_OFF_DEVICE))?;
        Ok(!held && Self::any_key_tx(tx, stream_id, epoch, &ours(GRANTED))?)
    }

    /// The highest epoch of `stream_id` that counts: where this device holds a
    /// key of the account's ([`COUNTED_KEY`]), and no step up to it is longer
    /// than [`MAX_EPOCH_LEAP`]. `None` where there is none.
    ///
    /// The steps are over every epoch anybody has named in an envelope, one
    /// addressed to another device and one from a cut-off device included.
    /// Every device is sent every envelope, so an epoch an honest device
    /// reached is reached here too, by the same steps. That is what keeps a key
    /// planted with one device from separating it from the others (issue
    /// #1559). The account's keys this device holds without an envelope need no
    /// steps: it minted them or was given them with its vault.
    ///
    /// Decided over what is stored, so an envelope that arrives before the one
    /// a step below it is not lost.
    ///
    /// # Errors
    /// SQLite failure.
    // The tests' older build is a field of the keychain, and nothing else is read.
    #[cfg_attr(not(test), allow(clippy::unused_self))]
    pub(crate) fn counted_epoch_tx(
        &self,
        tx: &rusqlite::Transaction<'_>,
        stream_id: &[u8; 16],
    ) -> rusqlite::Result<Option<u32>> {
        #[cfg(test)]
        if self.is_older_build() {
            return self.older_live_epoch_tx(tx, stream_id);
        }
        let highest = |filter: &str| {
            let sql = format!(
                "SELECT MAX(k.epoch) FROM stream_keys k WHERE k.stream_id = ?
                 AND {COUNTED_KEY} AND {filter}"
            );
            Self::epoch_query(tx, &sql, stream_id)
        };
        let Some(top) = highest("1")? else {
            // A row whose epoch does not fit is an error, not an absence that a
            // mint would answer.
            self.max_epoch_tx(tx, stream_id)?;
            return Ok(None);
        };
        let reach = Self::reach_tx(tx, stream_id)?;
        if top <= reach {
            return Ok(Some(top));
        }
        highest(&format!("k.epoch <= {reach}"))
    }

    /// The highest epoch of `stream_id` that steps of at most [`MAX_EPOCH_LEAP`]
    /// lead to ([`Self::counted_epoch_tx`]). Any epoch named at or below it is
    /// one they lead to as well.
    ///
    /// One query however many steps there are, since a cut-off device chooses how
    /// many. A caller that asks about every epoch of a Stream asks this once.
    pub(crate) fn reach_tx(
        tx: &rusqlite::Transaction<'_>,
        stream_id: &[u8; 16],
    ) -> rusqlite::Result<u32> {
        let given = format!(
            "SELECT MAX(k.epoch) FROM stream_keys k WHERE k.stream_id = ?
             AND {COUNTED_KEY} AND k.source != 'envelope'"
        );
        let mut reach = Self::epoch_query(tx, &given, stream_id)?.unwrap_or(0);
        let mut stmt = tx.prepare(
            "SELECT epoch FROM stream_keys WHERE stream_id = ?1 AND epoch > ?2
             UNION
             SELECT epoch FROM stream_key_holders WHERE stream_id = ?1 AND epoch > ?2
             ORDER BY epoch",
        )?;
        let mut named = stmt.query(params![&stream_id[..], reach])?;
        while let Some(row) = named.next()? {
            match u32::try_from(row.get::<_, i64>(0)?) {
                Ok(epoch) if epoch - reach <= MAX_EPOCH_LEAP => reach = epoch,
                _ => break,
            }
        }
        Ok(reach)
    }

    /// The vault-meta key an op of the engine's own is sealed under: a
    /// `key_envelope` of another Stream, a certificate, a withdrawal. A
    /// revocation goes under the genesis (`Engine::revocation_key`).
    ///
    /// Such an op never mints. Several devices write one on applying the same
    /// revocation, and it has to reach every device that has not received the
    /// rotation. So where the live
    /// epoch is one a cut-off device holds, this is that epoch, which the
    /// others hold too, and that device reads the op. What a person writes to
    /// the vault-meta stream goes through `Engine::ensure_stream_epoch` and
    /// mints.
    ///
    /// Failing any epoch that counts, the highest held. `None` where this
    /// device holds no vault-meta key.
    ///
    /// # Errors
    /// SQLite failure, or a damaged key.
    pub(crate) fn control_key_tx(
        &self,
        tx: &rusqlite::Transaction<'_>,
    ) -> rusqlite::Result<Option<(u32, StreamKey)>> {
        let stream_id = &crate::engine::META_STREAM;
        if let Some(live) = self.current_stream_key_tx(tx, stream_id)? {
            return Ok(Some(live));
        }
        let epoch = match self.counted_epoch_tx(tx, stream_id)? {
            None => self.max_epoch_tx(tx, stream_id)?,
            counted => counted,
        };
        // One whose holders nobody named may be one no other member holds: it is
        // passed over for the highest that is not. Failing that too, as on a
        // device that has just paired, it is what there is.
        let sql = format!(
            "SELECT MAX(k.epoch) FROM stream_keys k WHERE k.stream_id = ?
             AND {COUNTED_KEY} AND {KNOWN_ORIGIN} AND k.epoch <= {}",
            epoch.unwrap_or(0)
        );
        let epoch = Self::epoch_query(tx, &sql, stream_id)?.or(epoch);
        epoch.map_or(Ok(None), |epoch| self.key_at_tx(tx, stream_id, epoch))
    }

    /// The highest epoch this device holds a key for on `stream_id`, whoever
    /// delivered it and whether or not it counts.
    ///
    /// # Errors
    /// SQLite failure.
    pub fn max_epoch_tx(
        &self,
        tx: &rusqlite::Transaction<'_>,
        stream_id: &[u8; 16],
    ) -> rusqlite::Result<Option<u32>> {
        Self::epoch_query(
            tx,
            "SELECT MAX(epoch) FROM stream_keys WHERE stream_id = ?",
            stream_id,
        )
    }

    /// Whether this device holds a key at `(stream_id, epoch)` that satisfies
    /// `predicate`, over the row aliased `k`.
    pub(super) fn any_key_tx(
        tx: &rusqlite::Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
        predicate: &str,
    ) -> rusqlite::Result<bool> {
        tx.query_row(
            &format!(
                "SELECT EXISTS (SELECT 1 FROM stream_keys k
                 WHERE k.stream_id = ? AND k.epoch = ? AND {predicate})"
            ),
            params![&stream_id[..], epoch],
            |r| r.get(0),
        )
    }

    pub(super) fn epoch_query(
        tx: &rusqlite::Transaction<'_>,
        sql: &str,
        stream_id: &[u8; 16],
    ) -> rusqlite::Result<Option<u32>> {
        let epoch: Option<i64> = tx
            .query_row(sql, params![&stream_id[..]], |r| r.get(0))
            .optional()?
            .flatten();
        // A negative or out-of-`u32` epoch used to read as `1`, the genesis
        // epoch — a valid-looking answer that sends the key lookup to a row
        // that is not there and `mint_epoch` to overwrite a stream that is far
        // past it. There is no safe substitute for an epoch, so there is no
        // substitute.
        epoch
            .map(|e| u32::try_from(e).map_err(|_| keychain_row_error("stream_keys.epoch")))
            .transpose()
    }

    /// The live `(epoch, key)` for `stream_id`, or `None` if this device has to
    /// mint one before it writes ([`Self::current_epoch_tx`]).
    ///
    /// When two devices minted the same epoch this returns the lowest `key_id`
    /// of the account's keys there, so a device's choice of which to seal under
    /// is deterministic rather than dependent on row order. A key only a
    /// read-bounded device sent is passed over. The vault-meta genesis is chosen by row order
    /// instead; see `Self::preferred_wrap_tx`.
    ///
    /// # Errors
    /// SQLite failure.
    pub fn current_stream_key_tx(
        &self,
        tx: &rusqlite::Transaction<'_>,
        stream_id: &[u8; 16],
    ) -> rusqlite::Result<Option<(u32, StreamKey)>> {
        // A derived-key test keychain always "has" every key, so an engine unit
        // test never mints one and never emits the `key_envelope` ops it has no
        // relay to carry. Without this the first vault-meta op of every test
        // would mint that stream's key mid-transaction and emit envelope ops
        // into the very stream whose sequence number the caller had already
        // read.
        #[cfg(test)]
        if self.test_derived_keys {
            return Ok(Some((
                LEGACY_EPOCH,
                legacy_derived_stream_key(&self.vault_root, stream_id, LEGACY_EPOCH),
            )));
        }
        let Some(epoch) = self.current_epoch_tx(tx, stream_id)? else {
            return Ok(None);
        };
        self.key_at_tx(tx, stream_id, epoch)
    }

    /// The key this device prefers at `(stream_id, epoch)`, `None` where it
    /// holds none, and an error where the one it prefers does not open.
    fn key_at_tx(
        &self,
        tx: &rusqlite::Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
    ) -> rusqlite::Result<Option<(u32, StreamKey)>> {
        let Some(wrapped) = self.preferred_wrap_tx(tx, stream_id, epoch)? else {
            return Ok(None);
        };
        // An unopenable *live* key is an error, not an absence.
        //
        // `Ok(None)` here means there is no key to write under, and
        // `Engine::ensure_stream_epoch` answers it by minting. `mint_epoch`
        // goes above the epochs held, so the mint is not a repair: it is epoch N+1, broadcast to every peer as
        // `key_envelope` ops, with every subsequent op sealed under it. One
        // corrupt or wrong-root row therefore produced a full, silent,
        // unannounced rotation — no revocation, no operator action, no error —
        // and parked every peer's ops at epoch N until the deferred TTL dropped
        // them. The corrupt row survived and never re-triggered, because the
        // live epoch was now past it.
        //
        // `load_cache` still skips such a row at open (one unreadable row is
        // not a lost vault, and that is the right call there, because the rest
        // of the vault works). This is the point of use, where the answer
        // decides whether to mint, and here the two cases have to be told
        // apart.
        match unwrap_stream_key(&self.vault_root, &wrapped, stream_id, epoch) {
            Ok(key) => Ok(Some((epoch, key))),
            Err(_) => Err(keychain_row_error("stream_keys.wrapped")),
        }
    }

    /// Mint the next epoch for `stream_id`: 32 fresh random bytes, wrapped and
    /// persisted, returned so the caller can seal `key_envelope` ops with it.
    ///
    /// # Errors
    /// SQLite failure.
    pub fn mint_epoch(
        &self,
        tx: &rusqlite::Transaction<'_>,
        stream_id: &[u8; 16],
        rng: &dyn Rng,
        now_ms: u64,
    ) -> rusqlite::Result<(u32, StreamKey)> {
        self.mint_epoch_above(tx, stream_id, 0, rng, now_ms)
    }

    /// [`Self::mint_epoch`], above `above` as well.
    ///
    /// The epoch is one above the counted one, or above a higher key held
    /// within [`MAX_EPOCH_LEAP`] of it. Those are a cut-off device's, and
    /// landing above them takes a device that has not heard off them too. The
    /// limit is what `core-v0.2.0` accepts from a device it is level with, so
    /// no key planted here makes this device mint what another refuses.
    ///
    /// Counting from keys held also keeps the one derived key, the vault-meta
    /// genesis, from ever being minted over a row that already holds it: epoch
    /// 1 is chosen only when this stream holds no key there.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn mint_epoch_above(
        &self,
        tx: &rusqlite::Transaction<'_>,
        stream_id: &[u8; 16],
        above: u32,
        rng: &dyn Rng,
        now_ms: u64,
    ) -> rusqlite::Result<(u32, StreamKey)> {
        let counted = self.counted_epoch_tx(tx, stream_id)?.unwrap_or(0);
        #[cfg(test)]
        let limit = if self.is_older_build() {
            u32::MAX
        } else {
            counted.saturating_add(MAX_EPOCH_LEAP)
        };
        #[cfg(not(test))]
        let limit = counted.saturating_add(MAX_EPOCH_LEAP);
        let held: Option<u32> = tx.query_row(
            "SELECT MAX(epoch) FROM stream_keys WHERE stream_id = ? AND epoch < ?",
            params![&stream_id[..], limit],
            |r| r.get(0),
        )?;
        let epoch = counted.max(held.unwrap_or(0)).max(above).saturating_add(1);
        let key = self.fresh_key(stream_id, epoch, rng);
        insert_stream_key_row(
            tx,
            &self.vault_root,
            stream_id,
            epoch,
            &key,
            KeySource::Local,
            rng,
            now_ms,
        )?;
        self.cache_insert(stream_id, epoch, &key);
        Ok((epoch, key))
    }

    /// Record a Stream key this device learned from somewhere other than its
    /// own minting. Idempotent on `(stream_id, epoch, key_id)`.
    ///
    /// Returns `true` if the key was new to this device, which is what tells
    /// the caller to drain [`deferred_ops`](crate::engine) for that key.
    ///
    /// # Errors
    /// SQLite failure.
    pub fn absorb_stream_key(
        &self,
        tx: &rusqlite::Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
        key: &StreamKey,
        source: KeySource,
        rng: &dyn Rng,
        now_ms: u64,
    ) -> rusqlite::Result<bool> {
        let changed = insert_stream_key_row(
            tx,
            &self.vault_root,
            stream_id,
            epoch,
            key,
            source,
            rng,
            now_ms,
        )?;
        if changed {
            self.cache_insert(stream_id, epoch, key);
        }
        Ok(changed)
    }

    /// Take the Stream keys of the vault file a restore replaced (ADR-0079).
    ///
    /// The log replayed from that file does not carry them all: a key this
    /// device minted, or was handed when it paired, was never sealed to it,
    /// so no `key_envelope` it can open holds it. A key whose wrap does not
    /// open under this vault's root is passed over, as [`Self::load_cache`]
    /// passes over such a row.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn absorb_replaced_keys(
        &self,
        tx: &rusqlite::Transaction<'_>,
        keys: &[ReplacedKey],
    ) -> rusqlite::Result<()> {
        for k in keys {
            let Ok(key) = unwrap_stream_key(&self.vault_root, &k.wrapped, &k.stream_id, k.epoch)
            else {
                continue;
            };
            insert_replaced_key(tx, k)?;
            self.cache_insert(&k.stream_id, k.epoch, &key);
        }
        Ok(())
    }

    /// 32 fresh random bytes — the whole point of ADR-0024, and the reason a
    /// Stream key can be rotated at all.
    // `self` is read only by the `cfg(test)` branch below, which is the whole
    // point of it being a method: a derived-key test keychain has to mint the
    // key the other replica would derive. Taking `&self` unconditionally keeps
    // one call site rather than two.
    #[allow(clippy::unused_self)]
    fn fresh_key(&self, stream_id: &[u8; 16], epoch: u32, rng: &dyn Rng) -> StreamKey {
        #[cfg(test)]
        if self.test_derived_keys {
            return legacy_derived_stream_key(&self.vault_root, stream_id, epoch);
        }
        if let Some(key) = self.meta_genesis_key(stream_id, epoch) {
            return key;
        }
        let mut bytes = [0u8; 32];
        rng.fill_bytes(&mut bytes);
        let key = StreamKey::from_bytes(bytes);
        bytes.zeroize();
        key
    }

    /// The vault-meta stream's **genesis** key, derived from the account
    /// identity instead of drawn at random. `None` for every other
    /// `(stream, epoch)` and on any device that does not hold `ID_D_priv`.
    ///
    /// # Why one key in this hierarchy is derived
    ///
    /// ADR-0024 decision 4 seals every `(stream_id, epoch)` key to the
    /// identity's `ID_D_pub` as well as to each device, "so the recovery path
    /// can reach them". Every one of those `key_envelope` ops lives in the
    /// **vault-meta stream**, and an op in a stream is sealed under that
    /// stream's key — including, at epoch 1, the ops that carry that very key.
    /// [`crate::engine::Engine::emit_key_envelopes`] passes `seal_under: None`
    /// at a genesis mint, and `emit_control_op` resolves that to the
    /// vault-meta epoch it is in the middle of minting.
    ///
    /// So the identity copy of the vault-meta genesis key is sealed under the
    /// vault-meta genesis key. A recovering device holds `ID_D_priv` and can
    /// open nothing with it: the outer AEAD never yields the inner HPKE
    /// ciphertext, the op parks in `deferred_ops`, and every later epoch —
    /// which is sealed under its predecessor, correctly — is stranded behind
    /// it. The vault syncs, applies nothing, and presents as an empty account,
    /// which is what `docs/03-crypto/recovery.md` §Recovery flow step 8 warns
    /// looks exactly like success.
    ///
    /// Deriving this one key from `ID_D_priv` breaks the cycle and nothing
    /// else: the recovering vault recomputes the founder's vault-meta genesis
    /// key, opens the log, and takes every other Stream key out of it through
    /// the identity envelopes that were already being emitted.
    ///
    /// # What it costs
    ///
    /// Nothing that `ID_D_priv` did not already cost. `recovery.md` §The cost
    /// of that, stated plainly already records that `ID_D_priv` is a long-lived
    /// unwrapping key whose compromise reaches every epoch ever sealed to it;
    /// this makes the genesis epoch reachable by the same key rather than by a
    /// second one. It is gated by the same 256-bit recovery code through the
    /// same Argon2id, it adds no primitive outside ADR-0004's frozen suite
    /// (BLAKE3 `derive_key`, which already produces `device_id` and
    /// `stream_key_id`), and it changes no stored or wire format: the result is
    /// an ordinary `stream_keys` row.
    ///
    /// A device admitted by **pairing** holds no `ID_D_priv` and returns `None`
    /// here, which is correct and costs it nothing: its payload carried the
    /// account's epochs, so it never mints a vault-meta genesis at all.
    pub(super) fn meta_genesis_key(&self, stream_id: &[u8; 16], epoch: u32) -> Option<StreamKey> {
        if *stream_id != crate::engine::META_STREAM || epoch != GENESIS_EPOCH {
            return None;
        }
        // Under the lock for the same reason every other reader is: identity
        // rotation swaps this in place, and a genesis key derived from half of
        // one identity and half of another would open nothing.
        let state = self.identity.lock();
        let dh = state.identity.dh_secret.as_ref()?;
        let mut ikm = [0u8; 48];
        let mut secret = dh.secret_bytes();
        ikm[..32].copy_from_slice(&secret);
        ikm[32..].copy_from_slice(&state.identity.identity_id);
        secret.zeroize();
        let mut bytes = derive_key_32(META_GENESIS_CONTEXT, &ikm);
        ikm.zeroize();
        let key = StreamKey::from_bytes(bytes);
        bytes.zeroize();
        Some(key)
    }

    fn cache_insert(&self, stream_id: &[u8; 16], epoch: u32, key: &StreamKey) {
        let mut cache = self.cache.lock();
        let slot = cache.entry((*stream_id, epoch)).or_default();
        if !slot.iter().any(|k| k == key) {
            slot.push(key.clone());
        }
    }

    /// Every `(stream_id, live epoch)` this device holds a key for, **and the
    /// rows it could not turn into one**.
    ///
    /// This is the rotation set: revoking a device mints a new epoch for every
    /// stream in it, the vault-meta stream and the private domain included
    /// (ADR-0046 §2: it rotates with every Stream, without exception).
    ///
    /// # Why this returns two lists and not one
    ///
    /// A `stream_keys`, `streams` or `ops` row whose `stream_id` is not 16
    /// bytes cannot be rotated — the id names nothing, and there is no stream
    /// to mint an epoch for. It is *not* zero-padded into `[0u8; 16]`, which is
    /// the vault-meta stream and would file a stranger's key against it.
    ///
    /// Dropping it silently is the part that was wrong. This is the revocation
    /// set, so a row dropped here is a stream the revoked device goes on
    /// reading — and `revoke_device` used to return success having not rotated
    /// it. A security operation that reports success without having done the
    /// thing is the failure this module spent the rest of its audit removing.
    ///
    /// Raising instead would be worse, and that is not the alternative. The
    /// user's answer to "my laptop was stolen" must not be an error that leaves
    /// *every* stream unrotated, because the device that is gone is the whole
    /// scenario. So the revocation succeeds partially and says so: the caller
    /// rotates [`RotationSet::streams`] and reports
    /// [`RotationSet::unrotatable`], and a user learns their revocation is
    /// incomplete and which rows it could not reach.
    ///
    /// The same distinction one level up is issue #160 and
    /// [`Core::relay_revocation_pending`](crate::Core::relay_revocation_pending):
    /// a revocation has halves with different guarantees and a user is entitled
    /// to know which they have.
    ///
    /// # Errors
    /// SQLite failure.
    pub fn rotation_set(&self, tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<RotationSet> {
        let mut streams: std::collections::BTreeSet<[u8; 16]> = std::collections::BTreeSet::new();
        let mut unrotatable: std::collections::BTreeSet<Vec<u8>> =
            std::collections::BTreeSet::new();
        streams.insert(crate::engine::META_STREAM);
        streams.insert(PRIVATE_DOMAIN_BYTES);
        for sql in [
            "SELECT DISTINCT stream_id FROM stream_keys",
            "SELECT stream_id FROM streams",
            "SELECT DISTINCT stream_id FROM ops",
        ] {
            let mut stmt = tx.prepare(sql)?;
            let rows = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0))?;
            for row in rows {
                let raw = row?;
                // A `BTreeSet`, because the same malformed blob can appear in
                // all three queries and a user counting "streams I could not
                // rotate" must not be told three.
                match to16(&raw) {
                    Some(id) => {
                        streams.insert(id);
                    }
                    None => {
                        unrotatable.insert(raw);
                    }
                }
            }
        }
        Ok(RotationSet {
            streams: streams.into_iter().collect(),
            unrotatable: unrotatable.into_iter().collect(),
        })
    }
}
