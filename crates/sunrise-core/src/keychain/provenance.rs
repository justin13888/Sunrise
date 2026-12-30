//! Who else holds a Stream key, and which keys this device passes on.
//!
//! Every `key_envelope` says that a device has a key: the one it is addressed
//! to, whether or not this device can open it, the one that sent it, and those
//! it lists in `held_by`. Each is stored with whoever said it
//! ([`Keychain::record_key_holders`]), and the live epoch is chosen over what is
//! believed of that ([`Keychain::current_epoch_tx`], ADR-0041 §Decision 4).
//!
//! A key this device passes on arrives under this device's name. Without more,
//! a key a revoked device planted here would reach the next device as an honest
//! one, and that device would write under it (issue #1550). So a key travels one
//! of two ways:
//!
//! * **Only where it cannot be written under.** A build before `DOC_SCHEMA_V`
//!   38 knows no holders, and a sender cannot tell which build will read what
//!   it seals. So no device is sent a key only a read-bounded device vouches for
//!   at the epoch it would write under ([`Keychain::keys_to_pass_on_tx`],
//!   [`Keychain::pairing_stream_keys_tx`]), and the key bundle has such a key only
//!   below one of the account's own ([`Keychain::account_stream_keys_tx`]).
//! * **With its holders.** A `key_envelope` names the devices known to hold
//!   the key ([`Keychain::key_holders_tx`]). That covers what the first cannot:
//!   a sender that has not heard of the revocation.
//!
//! A sender may itself not know who holds a key: `core-v0.2.0` names nobody. So
//! an envelope also says who made the key, where its sender had that from whoever
//! did, and a key of which nobody says so is not written under while any device
//! is cut off ([`Keychain::record_envelope`], `KNOWN_ORIGIN`).

use rusqlite::{params, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use sunrise_crypto::{stream_key_id, unwrap_stream_key, StreamKey, STREAM_KEY_ID_LEN};

use super::predicates::{
    ACCOUNTED_FOR, BELIEVED, COUNTED_KEY, GRANTED, KNOWN_ORIGIN, MADE_BY_A_MEMBER,
    MAKER_HAS_A_PASSED_HOLE, WRITABLE_KEY,
};
use super::rows::{insert_holder_row, insert_origin_row};
use super::{Keychain, GENESIS_EPOCH};
use crate::bytes::{hex_bytes, hex_short, to16};
use crate::control_op::{KeyEnvelopePayload, KeyHolder, Recipient};
use crate::engine::META_STREAM;

/// The most holders one `key_envelope` names, and the most a recipient records
/// from one. An account has a handful of devices; this bounds what a member can
/// make every other device store.
pub(crate) const MAX_KEY_HOLDERS: usize = 64;

/// `stream_id -> epoch -> key`, as a `PairingGrant` carries them.
pub(crate) type PairingStreamKeys = BTreeMap<[u8; 16], BTreeMap<u32, [u8; 32]>>;

/// One Stream key a backfill sends.
#[derive(PartialEq)]
pub(crate) struct KeyToSend {
    pub(crate) stream_id: [u8; 16],
    pub(crate) epoch: u32,
    pub(crate) key: StreamKey,
}

/// What [`Keychain::keys_to_pass_on_tx`] decides.
#[derive(Default)]
pub(crate) struct KeysToPassOn {
    /// By stream, then epoch, ascending.
    pub(crate) send: Vec<KeyToSend>,
    /// The keys that are sent only where something was written under them, and
    /// only once the Stream has a newer epoch.
    pub(crate) held_back: KeysByStream,
}

/// `stream_id -> (epoch, key)`, ascending.
pub(crate) type KeysByStream = BTreeMap<[u8; 16], Vec<(u32, StreamKey)>>;

/// Whether `err` says a row does not decode, rather than that SQLite failed.
pub(crate) const fn is_damaged_row(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::FromSqlConversionFailure(..) | rusqlite::Error::InvalidColumnType(..)
    )
}

impl Keychain {
    /// The keys to seal to a device that may be missing any of them, and the
    /// ones to keep back for now.
    ///
    /// The caller has given every Stream a live epoch where it could
    /// (`Engine::keys_to_pass_on`). The recipient writes under the highest epoch
    /// it is sent, and one whose build reads no `held_by` credits every key to
    /// this device. So:
    ///
    /// * **At the live epoch, the account's keys**, all of them: two devices can
    ///   mint an epoch at once.
    /// * **Below it, every key**, a planted one too, to read with. **On the
    ///   vault-meta stream** not one beside a key of the account's: an older
    ///   build's live epoch falls back to a lower one there where the highest
    ///   stops being writable, so no epoch is out of its reach.
    /// * **Above it, and a planted key at it, nothing.**
    ///
    /// A key whose holders nobody named may be planted, so while a device is cut
    /// off it goes as one ([`KNOWN_ORIGIN`]).
    ///
    /// The keys those two leave out are in [`KeysToPassOn::held_back`], where
    /// they are within reach ([`Self::counted_epoch_tx`]).
    ///
    /// An ordinary Stream whose live key is damaged is left out whole and
    /// logged, as [`Self::pairing_stream_keys_tx`] leaves it out: its older
    /// epochs were superseded, and the recipient would write under the highest.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn keys_to_pass_on_tx(
        &self,
        tx: &Transaction<'_>,
    ) -> rusqlite::Result<KeysToPassOn> {
        let mut out = KeysToPassOn::default();
        for at in Self::held_epochs_tx(tx)?.chunk_by(|a, b| a.0 == b.0) {
            let stream_id = at[0].0;
            let live = self.current_epoch_tx(tx, &stream_id)?;
            let reach = Self::reach_tx(tx, &stream_id)?;
            let damaged = match live {
                Some(live) => self.preferred_key_tx(tx, &stream_id, live)?.is_none(),
                None => false,
            };
            if damaged {
                tracing::warn!(
                    ev = "core.key.backfill_stream_damaged",
                    stream_h = hex_short(&stream_id),
                    "a stream's live key does not open, so a device being sent its keys \
                     is not sent the older ones"
                );
                if stream_id != META_STREAM {
                    continue;
                }
            }
            // Nobody that keeps this rule could have written further on, and an
            // epoch above it would be out of reach too.
            for &(_, epoch) in at.iter().take_while(|(_, epoch)| *epoch <= reach) {
                let sound = format!("{COUNTED_KEY} AND {KNOWN_ORIGIN}");
                let ours = Self::key_ids_tx(tx, &stream_id, epoch, &sound)?;
                let (ours, planted): (Vec<_>, Vec<_>) = self
                    .stream_keys_at(&stream_id, epoch)
                    .into_iter()
                    .partition(|k| ours.contains(&stream_key_id(k)));
                let below = live.is_some_and(|live| epoch < live);
                let mut send = Vec::new();
                let mut hold = Vec::new();
                if below || live == Some(epoch) {
                    let beside = stream_id == META_STREAM && !ours.is_empty();
                    send = ours;
                    if below && !beside {
                        send.extend(planted);
                    } else {
                        hold = planted;
                    }
                } else {
                    hold.extend(ours.into_iter().chain(planted));
                }
                if !hold.is_empty() {
                    let keys = hold.into_iter().map(|key| (epoch, key));
                    out.held_back.entry(stream_id).or_default().extend(keys);
                }
                out.send.extend(send.into_iter().map(|key| KeyToSend {
                    stream_id,
                    epoch,
                    key,
                }));
            }
        }
        Ok(out)
    }

    /// The keys that another member may lack now that the devices in `cut` are
    /// cut off, where they are within reach ([`Self::counted_epoch_tx`]).
    ///
    /// Those a device in `cut` holds or has said something about, and those the
    /// account counts though nobody says who made them ([`KNOWN_ORIGIN`]). It may
    /// have planted the key, and what it said of who else has it is not believed
    /// any more. Whether the key counts as the account's says nothing of that:
    /// this device, or another that had not heard, only had to pass it on once.
    ///
    /// None that a member made ([`MADE_BY_A_MEMBER`]): a device it left out may
    /// be one this device has not heard is cut off. Without `granted`, none this
    /// device had from a grant either, which whoever gave it answers for.
    pub(crate) fn touched_by_tx(
        &self,
        tx: &Transaction<'_>,
        cut: &BTreeSet<[u8; 16]>,
        granted: bool,
    ) -> rusqlite::Result<KeysByStream> {
        let cut: Vec<String> = cut
            .iter()
            .map(|id| format!("x'{}'", hex_bytes(id)))
            .collect();
        let cut = cut.join(", ");
        let left_out = if granted { "0" } else { GRANTED };
        let mut stmt = tx.prepare(&format!(
            "SELECT k.stream_id, k.epoch, k.key_id FROM stream_keys k
             WHERE k.epoch >= 1 AND NOT {MADE_BY_A_MEMBER} AND NOT {left_out}
               AND (({COUNTED_KEY}) AND NOT {KNOWN_ORIGIN} OR EXISTS (
                 SELECT 1 FROM stream_key_holders h
                 WHERE h.stream_id = k.stream_id AND h.epoch = k.epoch AND h.key_id = k.key_id
                   AND (h.holder_device_id IN ({cut}) OR h.named_by IN ({cut}))))
             ORDER BY k.stream_id, k.epoch, k.key_id"
        ))?;
        let mut rows = stmt.query([])?;
        let mut out = KeysByStream::new();
        let mut reach = None;
        while let Some(row) = rows.next()? {
            let Some(stream_id) = to16(&row.get::<_, Vec<u8>>(0)?) else {
                continue;
            };
            let (epoch, key_id): (u32, Vec<u8>) = (row.get(1)?, row.get(2)?);
            let reach = match reach {
                Some((of, reach)) if of == stream_id => reach,
                _ => reach.insert((stream_id, Self::reach_tx(tx, &stream_id)?)).1,
            };
            if epoch > reach {
                continue;
            }
            let at = self.stream_keys_at(&stream_id, epoch);
            let found = at.into_iter().find(|k| stream_key_id(k)[..] == key_id[..]);
            let keys = out.entry(stream_id).or_default();
            keys.extend(found.map(|key| (epoch, key)));
        }
        Ok(out)
    }

    /// The ids of the keys at `(stream_id, epoch)` that satisfy `predicate`.
    fn key_ids_tx(
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
        predicate: &str,
    ) -> rusqlite::Result<Vec<[u8; STREAM_KEY_ID_LEN]>> {
        let mut stmt = tx.prepare(&format!(
            "SELECT k.key_id FROM stream_keys k
             WHERE k.stream_id = ? AND k.epoch = ? AND {predicate}"
        ))?;
        let rows = stmt.query_map(params![&stream_id[..], epoch], |r| r.get::<_, Vec<u8>>(0))?;
        let ids = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ids
            .into_iter()
            .filter_map(|id| id.try_into().ok())
            .collect())
    }

    /// Whether a device believed here says `device` has been sent the key.
    ///
    /// By key and not by epoch: two devices can mint one epoch at once, and a
    /// statement about an epoch would stand for both keys. A false one costs
    /// `device` that key until the Stream's next epoch, and it takes a current
    /// member that knows the key's id to make one.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn was_sent_tx(
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
        key_id: [u8; STREAM_KEY_ID_LEN],
        device: &[u8; 16],
    ) -> rusqlite::Result<bool> {
        tx.query_row(
            &format!(
                "SELECT EXISTS (SELECT 1 FROM stream_key_holders h
                 WHERE h.stream_id = ? AND h.epoch = ? AND h.key_id = ?
                   AND h.holder_device_id = ? AND {BELIEVED})"
            ),
            params![&stream_id[..], epoch, &key_id[..], &device[..]],
            |r| r.get(0),
        )
    }

    /// Whether a member made the key and this device may lack something that
    /// member wrote, which can be its revocation of `recipient`. The key is then
    /// left to its maker, which answers the same certificate.
    ///
    /// It lacks something where the maker's vault-meta log has a hole here, or
    /// where only others say who made the key, because its maker's own envelopes
    /// come after whatever it revoked first. A hole that was passed counts where the
    /// maker's build does not name what a key comes after (`MAKER_HAS_A_PASSED_HOLE`).
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn maker_is_unheard_tx(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
        key_id: [u8; STREAM_KEY_ID_LEN],
        recipient: &[u8; 16],
    ) -> rusqlite::Result<bool> {
        let sql = format!(
            "SELECT count(*), count(*) FILTER (WHERE o.made_by IN (?4, ?5) OR (
                 o.made_by = o.named_by AND NOT {MAKER_HAS_A_PASSED_HOLE} AND NOT EXISTS (
                     SELECT 1 FROM ops p
                     WHERE p.stream_id = zeroblob(16) AND p.device_id = o.made_by
                       AND p.seq > COALESCE((
                           SELECT s.last_applied_seq FROM sync_cursors s
                           WHERE s.stream_id = p.stream_id AND s.device_id = p.device_id), 0))))
             FROM stream_key_origins o
             WHERE o.stream_id = ?1 AND o.epoch = ?2 AND o.key_id = ?3
               AND NOT EXISTS (SELECT 1 FROM cut_off_devices n
                               WHERE n.device_id IN (o.named_by, o.made_by))"
        );
        let (makers, heard): (i64, i64) = tx.query_row(
            &sql,
            params![
                &stream_id[..],
                epoch,
                &key_id[..],
                &self.device_id[..],
                &recipient[..]
            ],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(makers > 0 && heard == 0)
    }

    /// Whether every key of the account's at `stream_id`'s counted epoch has been
    /// here since `since_ms`: `None` where not, or where no epoch counts.
    ///
    /// The answer is the other devices known to have made one of them, as they
    /// themselves say. `core-v0.2.0` is not among them, since it names no maker,
    /// also where another device says that it made the key.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn resting_tx(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        since_ms: u64,
    ) -> rusqlite::Result<Option<Vec<[u8; 16]>>> {
        let Some(epoch) = self.counted_epoch_tx(tx, stream_id)? else {
            return Ok(None);
        };
        let at = format!("k.stream_id = ?1 AND k.epoch = ?2 AND {COUNTED_KEY}");
        let sql = format!("SELECT MAX(k.created_at_ms) FROM stream_keys k WHERE {at}");
        let newest: Option<i64> =
            tx.query_row(&sql, params![&stream_id[..], epoch], |r| r.get(0))?;
        let newest = newest.map_or(0, |ms| u64::try_from(ms).unwrap_or(0));
        if newest > since_ms {
            return Ok(None);
        }
        let mut stmt = tx.prepare(&format!(
            "SELECT DISTINCT o.made_by FROM stream_keys k
             JOIN stream_key_origins o ON o.stream_id = k.stream_id
              AND o.epoch = k.epoch AND o.key_id = k.key_id
             WHERE {at} AND o.known_from_seq = 0 AND o.made_by = o.named_by
               AND o.made_by != ?3
               AND NOT EXISTS (SELECT 1 FROM cut_off_devices n
                               WHERE n.device_id = o.made_by)"
        ))?;
        let me = self.device_id;
        let makers = stmt.query_map(params![&stream_id[..], epoch, &me[..]], |r| {
            r.get::<_, Vec<u8>>(0)
        })?;
        let makers = makers.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Some(makers.iter().filter_map(|id| to16(id)).collect()))
    }

    /// The devices believed to hold the key, for the envelope that sends it to
    /// `recipient`, which is left out since the envelope names it already.
    ///
    /// The key's maker is first and this device next, where whoever made it said
    /// so to this device itself ([`Self::key_maker_tx`]). This device is not on
    /// the list otherwise, and that is how the recipient tells.
    ///
    /// Devices whose reads this replica bounds come first, then the others with a
    /// certificate here. So the cap can only drop one that is still trusted, and
    /// never drops a real one for an id nobody has.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn key_holders_tx(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
        key_id: [u8; STREAM_KEY_ID_LEN],
        recipient: Option<&[u8; 16]>,
    ) -> rusqlite::Result<Vec<KeyHolder>> {
        #[cfg(test)]
        if self.is_older_build() {
            return Ok(Vec::new());
        }
        let me = self.device_id;
        // A maker the envelope is addressed to knows it.
        let maker = self
            .key_maker_tx(tx, stream_id, epoch, key_id)?
            .filter(|maker| Some(maker) != recipient);
        let said = maker.map_or([None, None], |maker| [Some(maker), Some(me)]);
        let mut stmt = tx.prepare(&format!(
            "SELECT DISTINCT h.holder_device_id FROM stream_key_holders h
             WHERE h.stream_id = ? AND h.epoch = ? AND h.key_id = ? AND {BELIEVED}
             ORDER BY NOT EXISTS (SELECT 1 FROM cut_off_devices b
                                  WHERE b.device_id = h.holder_device_id),
                      NOT EXISTS (SELECT 1 FROM devices d
                                  WHERE d.device_id = h.holder_device_id),
                      h.holder_device_id"
        ))?;
        let ids = stmt
            .query_map(params![&stream_id[..], epoch, &key_id[..]], |r| {
                r.get::<_, Vec<u8>>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let others = ids.iter().filter_map(|id| to16(id));
        let mut listed: Vec<[u8; 16]> = said.into_iter().flatten().collect();
        listed.dedup();
        for id in others.filter(|id| *id != me && Some(id) != recipient) {
            if !listed.contains(&id) {
                listed.push(id);
            }
        }
        listed.truncate(MAX_KEY_HOLDERS);
        Ok(listed
            .into_iter()
            .map(|device_id| KeyHolder { device_id })
            .collect())
    }

    /// Who made the key, where this device did or whoever did told it so. What
    /// anybody else says of it is not passed on: a device cut off later could
    /// have said it, and it would then be believed as this device's word.
    pub(super) fn key_maker_tx(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
        key_id: [u8; STREAM_KEY_ID_LEN],
    ) -> rusqlite::Result<Option<[u8; 16]>> {
        let local = "k.source = 'local'";
        if Self::key_ids_tx(tx, stream_id, epoch, local)?.contains(&key_id) {
            return Ok(Some(self.device_id));
        }
        if !Self::key_ids_tx(tx, stream_id, epoch, ACCOUNTED_FOR)?.contains(&key_id) {
            return Ok(None);
        }
        let mut stmt = tx.prepare(
            "SELECT o.made_by FROM stream_key_origins o
             WHERE o.stream_id = ? AND o.epoch = ? AND o.key_id = ? AND o.made_by = o.named_by
               AND NOT EXISTS (SELECT 1 FROM cut_off_devices n WHERE n.device_id = o.made_by)
             ORDER BY o.made_by LIMIT 1",
        )?;
        let mut rows = stmt.query(params![&stream_id[..], epoch, &key_id[..]])?;
        let maker: Option<Vec<u8>> = rows.next()?.map(|r| r.get(0)).transpose()?;
        Ok(maker.and_then(|id| to16(&id)))
    }

    /// Record that `named_by` sealed the key to `recipient`, in an envelope this
    /// device sent or one addressed to another device.
    ///
    /// Stored whoever says it, because that an epoch was named at all counts
    /// ([`Self::counted_epoch_tx`]), and for a device with no certificate here,
    /// because an honest sender had one. That is one row for one envelope, as
    /// the op log keeps one. A device that names itself is not recorded: a row
    /// whose two devices are the same is proof that the key was opened here.
    /// Nor is a planted key this device passes on to read with: its own word
    /// would make the key the account's.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn record_key_recipient(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
        key_id: [u8; STREAM_KEY_ID_LEN],
        recipient: &[u8; 16],
        named_by: &[u8; 16],
    ) -> rusqlite::Result<()> {
        #[cfg(test)]
        if self.is_older_build() && *named_by != self.device_id {
            return Ok(());
        }
        if recipient == named_by || *recipient == self.device_id {
            return Ok(());
        }
        if *named_by == self.device_id
            && !Self::key_ids_tx(tx, stream_id, epoch, COUNTED_KEY)?.contains(&key_id)
        {
            return Ok(());
        }
        insert_holder_row(tx, stream_id, epoch, &key_id, recipient, named_by)
    }

    /// Record the devices an envelope says hold its key, beside the one that
    /// sent it.
    ///
    /// The claim is `named_by`'s and is not checked. A false one can make this
    /// device rotate a Stream, and cannot make a key writable. It is believed
    /// only while `named_by` is not cut off, so what a cut-off device says costs
    /// nothing, whether it said it before or after this device heard.
    ///
    /// Only a device with a certificate here, or one this device bounds, is
    /// recorded. An id nobody has can never be revoked, so it would say nothing,
    /// and recording it would let a member grow this table at will and crowd the
    /// real holders out of the lists this device sends. An envelope costs at most
    /// [`MAX_KEY_HOLDERS`] lookups however long its list is. No honest sender
    /// writes a longer one.
    ///
    /// A list with its sender on it has whoever made the key first
    /// ([`Self::key_holders_tx`]). That is believed as the rest is.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn record_key_holders(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
        key_id: [u8; STREAM_KEY_ID_LEN],
        holders: &[KeyHolder],
        named_by: &[u8; 16],
    ) -> rusqlite::Result<()> {
        #[cfg(test)]
        if self.is_older_build() {
            return Ok(());
        }
        let named = holders.iter().take(MAX_KEY_HOLDERS);
        if let Some(maker) = named.clone().next() {
            if named.clone().any(|h| h.device_id == *named_by) {
                let key = (stream_id, epoch, &key_id[..]);
                insert_origin_row(tx, key, &maker.device_id, named_by, 0)?;
            }
        }
        for holder in named.filter(|h| h.device_id != self.device_id && h.device_id != *named_by) {
            let known: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM devices WHERE device_id = ?1)
                     OR EXISTS (SELECT 1 FROM device_read_bounds WHERE device_id = ?1)",
                params![&holder.device_id[..]],
                |r| r.get(0),
            )?;
            if known {
                insert_holder_row(tx, stream_id, epoch, &key_id, &holder.device_id, named_by)?;
            }
        }
        Ok(())
    }

    /// Record what an envelope of `sender` says of who holds its key and who made
    /// it, whomever it is addressed to. `seq` is the op's own, and `brought` whether the
    /// envelope is what this device has the key from.
    ///
    /// Every build seals a key it mints to the account identity, after sealing it
    /// to every device, and `core-v0.2.0` seals no other key there. So a copy for
    /// the identity that lists nobody says that the sender made the key, and the
    /// envelopes before it say whom it gave it to: that is known once those are
    /// here.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn record_envelope(
        &self,
        tx: &Transaction<'_>,
        p: &KeyEnvelopePayload,
        sender: &[u8; 16],
        seq: u64,
        brought: bool,
    ) -> rusqlite::Result<()> {
        if p.epoch < GENESIS_EPOCH || *sender == self.device_id {
            return Ok(());
        }
        let late = !brought && Self::is_late_word_tx(tx, p, sender)?;
        if !late {
            self.record_what_it_names(tx, p, sender)?;
        }
        if p.held_by.is_empty() && matches!(p.recipient, Recipient::Identity(_)) {
            let key = (&p.stream_id, p.epoch, &p.key_id[..]);
            return insert_origin_row(tx, key, sender, sender, seq);
        }
        self.record_key_holders(tx, &p.stream_id, p.epoch, p.key_id, &p.held_by, sender)
    }

    /// Whether `sender` is cut off here and `p` is about a key this device has already.
    ///
    /// What a device said of a key counts after it is cut off (`keeps_its_word`). So it
    /// is not to begin then, or removing a device that lies would not stop it. One that
    /// brings the key along is heard: whoever cut the sender off may be who it warns of.
    fn is_late_word_tx(
        tx: &Transaction<'_>,
        p: &KeyEnvelopePayload,
        sender: &[u8; 16],
    ) -> rusqlite::Result<bool> {
        tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM cut_off_devices WHERE device_id = ?1)
                AND EXISTS (SELECT 1 FROM stream_keys
                            WHERE stream_id = ?2 AND epoch = ?3 AND key_id = ?4)",
            params![&sender[..], &p.stream_id[..], p.epoch, &p.key_id[..]],
            |r| r.get(0),
        )
    }

    /// Record what an envelope says its key goes with, for one of another device:
    /// the revocations it comes after and the account identity it is under.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn record_what_it_names(
        &self,
        tx: &Transaction<'_>,
        p: &KeyEnvelopePayload,
        sender: &[u8; 16],
    ) -> rusqlite::Result<()> {
        self.record_known_revocations(tx, p, sender)?;
        self.record_named_identity(tx, p, sender)
    }

    /// The wrapped key this device prefers at `(stream_id, epoch)`.
    ///
    /// A writable key first, then one of the account's, then the lowest
    /// `key_id`, so that two devices holding the same keys choose the same one.
    ///
    /// **The vault-meta genesis is the exception: the row stored first.** A
    /// vault is created holding that key (derived, paired or carried by its
    /// recovery code), so any other one arrived later, from a device that chose
    /// it. Who delivered it cannot decide here, because a recovery code names
    /// nobody, and neither can its id, which its author picked by trying. Rows
    /// keep the order they were stored in, and every path that copies them
    /// (the cache, the recovery blob, a restore) preserves it.
    #[cfg_attr(not(test), allow(clippy::unused_self))]
    pub(super) fn preferred_wrap_tx(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
    ) -> rusqlite::Result<Option<Vec<u8>>> {
        let order = if *stream_id == META_STREAM && epoch == GENESIS_EPOCH {
            "k.rowid".to_owned()
        } else {
            format!(
                "CASE WHEN {WRITABLE_KEY} THEN 0 WHEN {COUNTED_KEY} THEN 1 ELSE 2 END, k.key_id"
            )
        };
        #[cfg(test)]
        let order = if self.is_older_build() {
            let writable = super::older_build::WRITABLE;
            format!("CASE WHEN {writable} THEN 0 ELSE 1 END, k.key_id")
        } else {
            order
        };
        let mut stmt = tx.prepare(&format!(
            "SELECT k.wrapped FROM stream_keys k
             WHERE k.stream_id = ? AND k.epoch = ? ORDER BY {order} LIMIT 1"
        ))?;
        let mut rows = stmt.query(params![&stream_id[..], epoch])?;
        rows.next()?.map(|r| r.get(0)).transpose()
    }

    /// The vault-meta genesis epoch and its key: what a vault-meta envelope to
    /// a device that may hold nothing later is sealed under.
    ///
    /// Only ever [`GENESIS_EPOCH`]. A key held below it is one a device made up,
    /// and one held above it is not one every admitted device has. `None` where
    /// this device holds no genesis key it can open, and the caller falls back
    /// to the live epoch: the envelope may then wait at its recipient, but it is
    /// not sealed under a key somebody else chose.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn meta_genesis_tx(
        &self,
        tx: &Transaction<'_>,
    ) -> rusqlite::Result<Option<(u32, StreamKey)>> {
        Ok(self
            .preferred_key_tx(tx, &META_STREAM, GENESIS_EPOCH)?
            .map(|key| (GENESIS_EPOCH, key)))
    }

    /// [`Self::preferred_wrap_tx`], opened. `None` where there is no such key,
    /// or its wrap does not open.
    fn preferred_key_tx(
        &self,
        tx: &Transaction<'_>,
        stream_id: &[u8; 16],
        epoch: u32,
    ) -> rusqlite::Result<Option<StreamKey>> {
        Ok(self
            .preferred_wrap_tx(tx, stream_id, epoch)?
            .and_then(|w| unwrap_stream_key(&self.vault_root, &w, stream_id, epoch).ok()))
    }

    /// The keys a pairing grant carries: `stream_id -> epoch -> key`.
    ///
    /// The joiner stores them with no holders, so the highest of each Stream
    /// must be one it may write under. Each epoch gives the key this device
    /// prefers there, up to the live epoch and no further. A key below it is
    /// there to read with, and is carried whoever delivered it: a Stream a lost
    /// device created would otherwise open on the joiner only once this device
    /// next synced.
    ///
    /// The vault-meta stream is stricter: above the genesis it carries the
    /// account's own keys only, because an older build's live epoch falls back
    /// to a lower one there. A key left out reaches the joiner in the envelopes
    /// this device seals it once it applies the joiner's certificate, on the
    /// terms of [`Self::keys_to_pass_on_tx`].
    ///
    /// The caller makes sure every Stream *has* a live epoch first
    /// (`Engine::pairing_stream_keys`). A Stream that still has none, or whose
    /// live key does not open, is left out whole and logged: the epochs below
    /// were superseded, and the joiner would write under the highest it was
    /// handed. One damaged row stops no pairing. The vault-meta stream alone is
    /// carried without its live key, since a joiner without the genesis key
    /// could open nothing it is sent.
    ///
    /// # Errors
    /// SQLite failure.
    pub(crate) fn pairing_stream_keys_tx(
        &self,
        tx: &Transaction<'_>,
    ) -> rusqlite::Result<PairingStreamKeys> {
        let mut keys = PairingStreamKeys::new();
        for held in Self::held_epochs_tx(tx)?.chunk_by(|a, b| a.0 == b.0) {
            let stream_id = held[0].0;
            let live = match self.current_epoch_tx(tx, &stream_id) {
                Err(e) if !is_damaged_row(&e) => return Err(e),
                live => live.ok().flatten(),
            };
            let opens = match live {
                Some(live) => self.preferred_key_tx(tx, &stream_id, live)?.is_some(),
                None => false,
            };
            if !opens {
                tracing::warn!(
                    ev = "core.key.pairing_stream_damaged",
                    stream_h = hex_short(&stream_id),
                    "a stream has no live key this device can read, so a pairing grant \
                     does not carry it"
                );
                if stream_id != META_STREAM {
                    continue;
                }
            }
            for &(_, epoch) in held {
                if live.is_some_and(|live| epoch > live) {
                    continue;
                }
                if stream_id == META_STREAM
                    && epoch > GENESIS_EPOCH
                    && !Self::any_key_tx(tx, &stream_id, epoch, COUNTED_KEY)?
                {
                    continue;
                }
                if let Some(key) = self.preferred_key_tx(tx, &stream_id, epoch)? {
                    keys.entry(stream_id)
                        .or_default()
                        .insert(epoch, *key.as_bytes());
                }
            }
        }
        Ok(keys)
    }
}
