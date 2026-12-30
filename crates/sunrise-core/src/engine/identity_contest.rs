//! Which of several replacements of one account identity this device follows (ADR-0089).
//!
//! Whoever holds the secret of an identity can sign a replacement of it, a device that was
//! removed among them. Everything in such a replacement is its maker's to choose: its
//! time, the vault-meta epoch it is sealed under, and whom its roster names. What the
//! maker cannot write is another device's signature. So each device says which replacement
//! it followed first (`IdentityFollow`), and those words decide.
//!
//! | Rule | Where |
//! |---|---|
//! | A device counts by its first word alone | [`Engine::record_follow`] |
//! | It starts from its own word, or from what the identity it holds came from | [`Engine::own_choices`] |
//! | It follows nothing while it cannot tell where the identity it holds came from | [`OwnChoices::placed`] |
//! | With no word, it starts from the highest-ranked replacement that names it | [`Engine::first_choice`] |
//! | Only devices that one's own side names, and still does, count against it | [`Contest::voters`] |
//! | Two replacements are contested where one leaves the other's maker out | [`Contest::is_contested`] |
//! | A contested one is left for one that more than half of its roster followed | [`Contest::outvoted`] |
//! | Else the one more devices followed stands, and the old order breaks a tie | [`Contest::outranked`] |
//!
//! The rules read transitions, words, and the identity this device holds. They read
//! neither the revocation register nor the head, which both depend on the answer.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{params, Connection, OptionalExtension, Transaction};
use sunrise_crypto::identity_transition::{IdentityTransitionBody, IdentityTransitionSigs};
use sunrise_crypto::{verify_identity_transition, DeviceCert};

use super::identity::SIBLING_ORDER_DESC;
use super::{Engine, META_STREAM};
use crate::bytes::{hex_short, to16, to32, to64};
use crate::control_op::IdentityFollowPayload;
use crate::inner_op::{decode_inner_op, InnerOp};

/// `identity_id`, or `device_id`.
type Id = [u8; 16];

/// How many replacements of one identity [`Engine::first_choice`] reads the roster of.
const MAX_FIRST_CHOICES: usize = 16;

/// Where a replacement sorts in [`SIBLING_ORDER_DESC`], which is the order of the fields.
///
/// The ids are as wide as the row has them. Rust compares byte slices the way `SQLite`
/// compares blobs.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct SiblingRank {
    /// The vault-meta epoch the op was sealed under.
    pub meta_epoch: i64,
    /// The emitter's HLC physical half, as stored.
    pub hlc_physical_ms: i64,
    /// The emitter's HLC logical half: two ops in one millisecond still order.
    pub hlc_logical: i64,
    /// The device that signed the envelope.
    pub emitter_device_id: Vec<u8>,
    /// The successor, which is the table's primary key and makes the order total.
    pub to_identity_id: Vec<u8>,
}

/// One replacement of an identity, signed by that identity.
#[derive(Debug, Clone)]
struct Replacement {
    to: Id,
    to_pub: [u8; 32],
    maker: Id,
    rank: SiblingRank,
    /// The devices it keeps. Empty for a row of the chain record, which has no roster.
    keeps: BTreeSet<Id>,
    /// Whether it is sealed to whoever holds the recovery code.
    carries: bool,
}

/// One replacement of the account identity that this device follows, as a person is told
/// of it.
pub(super) struct Followed {
    /// The identity it installed.
    pub(super) to: Id,
    /// The device that made it.
    pub(super) maker: Id,
    /// When, by that device's clock.
    pub(super) at_ms: i64,
    /// Whether the recovery code of before no longer opens the account.
    pub(super) retired_code: bool,
    /// Whether another device replaced the same identity, and one of the two leaves the
    /// other's maker out. A person has to say which of them is theirs.
    pub(super) contested: bool,
}

/// What this device itself says of the replacements it knows.
pub(super) struct OwnChoices {
    /// The replacement it followed first, by the identity that was replaced.
    pub(super) of: BTreeMap<Id, Id>,
    /// Whether the replacements lead from the account's first identity to the one this
    /// device holds.
    ///
    /// A device paired after a replacement holds the new identity before it has that
    /// replacement. Until then a replacement of the first identity can be one its
    /// sponsor never followed, and it follows none.
    placed: bool,
}

/// `mine`, the replacement this device starts from, against `other`.
struct Contest<'a> {
    mine: &'a Replacement,
    other: &'a Replacement,
    /// The devices `mine` names, without those a later replacement that this device
    /// followed on from it left out.
    still_kept: &'a BTreeSet<Id>,
    /// The first word of each device on what replaced this identity.
    words: &'a BTreeMap<Id, Id>,
}

impl Contest<'_> {
    /// Whether this device leaves `mine` for `other`.
    fn is_lost(&self) -> bool {
        // A row of the chain record names nobody, so nothing can be said of it yet.
        if self.mine.keeps.is_empty() || self.other.keeps.is_empty() {
            return false;
        }
        if self.is_contested() {
            self.outvoted()
        } else {
            self.outranked()
        }
    }

    /// **Two replacements are contested where one leaves the other's maker out.** Then
    /// one of the two may be of a device that was removed. Where each names the other's
    /// maker, or both are sealed to the recovery code, their makers had not heard of
    /// each other, and neither takes the account from anybody.
    fn is_contested(&self) -> bool {
        let both_kept = self.other.keeps.contains(&self.mine.maker)
            && self.still_kept.contains(&self.other.maker);
        let both_carry = self.mine.carries && self.other.carries;
        !(both_kept || both_carry)
    }

    /// **The devices whose word counts for `other`**: those `mine` names, and that every
    /// later replacement on this side kept. `other`'s roster counts nobody, since its
    /// maker can name as many devices as it makes up.
    fn voters(&self) -> usize {
        self.still_kept
            .iter()
            .filter(|d| self.words.get(*d) == Some(&self.other.to))
            .count()
    }

    /// **A contested replacement is left where more than half of the devices it names
    /// followed the other one.** Its maker counts among them.
    fn outvoted(&self) -> bool {
        2 * self.voters() > self.mine.keeps.len()
    }

    /// **An uncontested replacement is left where more devices followed the other one**,
    /// of those both name, and the old order breaks a tie. Never where more of the
    /// devices `mine` names followed `mine`. Where nobody said a word, which is an account
    /// of older builds, the old order alone decides, as it does for them.
    fn outranked(&self) -> bool {
        let followed = |to: &Id, among: &BTreeSet<Id>| {
            let both = among.iter().filter(|d| self.other.keeps.contains(*d));
            both.filter(|d| self.words.get(*d) == Some(to)).count()
        };
        let for_mine = self.mine.keeps.iter();
        let for_mine = for_mine
            .filter(|d| self.words.get(*d) == Some(&self.mine.to))
            .count();
        let voters = self.voters();
        voters >= for_mine
            && (followed(&self.other.to, self.still_kept), &self.other.rank)
                > (followed(&self.mine.to, &self.mine.keeps), &self.mine.rank)
    }
}

/// The columns [`replacement`] reads.
const COLUMNS: &str = "to_identity_id, to_id_s_pub, to_id_d_pub, roster_digest, shares_digest,
     prev_sig, next_sig, meta_epoch, hlc_physical_ms, hlc_logical, emitter_device_id, payload";

/// The replacement in a row of [`COLUMNS`], where `from` signed it. `None` for a row
/// nobody can have signed.
fn replacement(
    r: &rusqlite::Row<'_>,
    from: &Id,
    from_pub: &[u8; 32],
) -> rusqlite::Result<Option<Replacement>> {
    let blob = |i: usize| r.get::<_, Vec<u8>>(i);
    let rank = SiblingRank {
        meta_epoch: r.get(7)?,
        hlc_physical_ms: r.get(8)?,
        hlc_logical: r.get(9)?,
        emitter_device_id: blob(10)?,
        to_identity_id: blob(0)?,
    };
    let link = (|| {
        let body = IdentityTransitionBody {
            from_identity_id: *from,
            to_identity_id: to16(&blob(0).ok()?)?,
            to_id_s_pub: to32(&blob(1).ok()?)?,
            to_id_d_pub: to32(&blob(2).ok()?)?,
            roster_digest: to32(&blob(3).ok()?)?,
            shares_digest: to32(&blob(4).ok()?)?,
        };
        let sigs = IdentityTransitionSigs {
            prev_sig: to64(&blob(5).ok()?)?,
            next_sig: to64(&blob(6).ok()?)?,
        };
        verify_identity_transition(&body, from_pub, &sigs).ok()?;
        Some((body, to16(&rank.emitter_device_id)?))
    })();
    let Some((body, maker)) = link else {
        return Ok(None);
    };
    let (keeps, carries) = roster_of(&blob(11)?);
    Ok(Some(Replacement {
        to: body.to_identity_id,
        to_pub: body.to_id_s_pub,
        maker,
        rank,
        keeps,
        carries,
    }))
}

/// The replacement of `from` by `to`, where `from` signed it.
fn replacement_to(
    conn: &Connection,
    from: &Id,
    from_pub: &[u8; 32],
    to: &Id,
) -> rusqlite::Result<Option<Replacement>> {
    conn.prepare(&format!(
        "SELECT {COLUMNS} FROM identity_transitions
         WHERE from_identity_id = ?1 AND to_identity_id = ?2"
    ))?
    .query_row(params![&from[..], &to[..]], |r| {
        replacement(r, from, from_pub)
    })
    .optional()
    .map(Option::flatten)
}

/// The devices a stored transition names, and whether it is sealed to the recovery code.
fn roster_of(payload: &[u8]) -> (BTreeSet<Id>, bool) {
    let Ok(InnerOp::IdentityTransition(p)) = decode_inner_op(payload) else {
        return (BTreeSet::new(), false);
    };
    let certs = p.roster.iter();
    let named = certs.filter_map(|e| Some(DeviceCert::from_cbor(&e.cert).ok()?.body.device_id));
    (named.collect(), p.identity_share.is_some())
}

impl Engine {
    /// The replacement of `from` this device follows, with its signing key.
    ///
    /// `seen` are the identities already on the chain, which cannot come again.
    pub(super) fn followed_replacement(
        &self,
        conn: &Connection,
        from: &Id,
        from_pub: &[u8; 32],
        own: &OwnChoices,
        seen: &BTreeSet<Id>,
    ) -> rusqlite::Result<Option<(Id, [u8; 32])>> {
        let one = |to: &Id| -> rusqlite::Result<Option<Replacement>> {
            if seen.contains(to) {
                return Ok(None);
            }
            replacement_to(conn, from, from_pub, to)
        };
        let mine = match own.of.get(from).map(one).transpose()?.flatten() {
            Some(mine) => mine,
            None if !own.placed => return Ok(None),
            None => match self.first_choice(conn, from, from_pub, seen)? {
                Some(first) => first,
                None => return Ok(None),
            },
        };
        let words = first_words(conn, from)?;
        // Nobody else's word counts, so a replacement only others followed needs no look.
        let mut others: BTreeSet<Id> = mine
            .keeps
            .iter()
            .filter_map(|d| words.get(d).copied())
            .collect();
        if !others.remove(&mine.to) {
            others.extend(Self::above(conn, from, &mine)?);
        }
        let mut best: Option<(usize, Replacement)> = None;
        if !others.is_empty() {
            let still_kept = Self::still_kept(conn, &mine, own)?;
            for to in &others {
                let Some(other) = one(to)? else { continue };
                let contest = Contest {
                    mine: &mine,
                    other: &other,
                    still_kept: &still_kept,
                    words: &words,
                };
                let won = (contest.voters(), &other.rank);
                let better = best.as_ref().is_none_or(|(n, b)| won > (*n, &b.rank));
                if better && contest.is_lost() {
                    best = Some((won.0, other));
                }
            }
        }
        let followed = best.map_or(mine, |(_, other)| other);
        Ok(Some((followed.to, followed.to_pub)))
    }

    /// The replacement of `from` to start from where this device has not said which it
    /// followed: the highest-ranked one whose roster names it, or else the highest-ranked.
    fn first_choice(
        &self,
        conn: &Connection,
        from: &Id,
        from_pub: &[u8; 32],
        seen: &BTreeSet<Id>,
    ) -> rusqlite::Result<Option<Replacement>> {
        let me = self.keychain.device_id();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM identity_transitions
             WHERE from_identity_id = ?1 ORDER BY {SIBLING_ORDER_DESC}"
        ))?;
        let mut rows = stmt.query([&from[..]])?;
        let mut first = None;
        let mut read = 0;
        while let Some(r) = rows.next()? {
            // One `from` did not sign costs whoever wrote it nothing, so it takes no place.
            let Some(next) = replacement(r, from, from_pub)? else {
                continue;
            };
            if seen.contains(&next.to) {
                continue;
            }
            if next.keeps.contains(&me) {
                return Ok(Some(next));
            }
            first.get_or_insert(next);
            read += 1;
            if read == MAX_FIRST_CHOICES {
                break;
            }
        }
        Ok(first)
    }

    /// The highest-ranked replacements of `from` that rank above `mine`.
    fn above(conn: &Connection, from: &Id, mine: &Replacement) -> rusqlite::Result<Vec<Id>> {
        let mut stmt = conn.prepare(&format!(
            "SELECT to_identity_id FROM identity_transitions
             WHERE from_identity_id = ?1 ORDER BY {SIBLING_ORDER_DESC} LIMIT ?2"
        ))?;
        let limit = i64::try_from(MAX_FIRST_CHOICES).unwrap_or(i64::MAX);
        let ids = stmt
            .query_map(params![&from[..], limit], |r| r.get::<_, Vec<u8>>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let ids = ids.iter().filter_map(|id| to16(id));
        Ok(ids.take_while(|id| *id != mine.to).collect())
    }

    /// The replacements this device follows, in order, for a person to read.
    pub(super) fn followed_replacements(
        &self,
        conn: &Connection,
    ) -> rusqlite::Result<Vec<Followed>> {
        let chain = self.chain_identities(conn)?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM identity_transitions
             WHERE from_identity_id = ?1 ORDER BY {SIBLING_ORDER_DESC}"
        ))?;
        let mut out = Vec::new();
        for link in chain.windows(2) {
            let ((from, from_pub), (to, _)) = (link[0], link[1]);
            let Some(mine) = replacement_to(conn, &from, &from_pub, &to)? else {
                continue;
            };
            let words = BTreeMap::new();
            let mut contested = false;
            let mut rivals = stmt.query([&from[..]])?;
            while let Some(r) = rivals.next()? {
                let Some(other) = replacement(r, &from, &from_pub)?.filter(|r| r.to != to) else {
                    continue;
                };
                let contest = Contest {
                    mine: &mine,
                    other: &other,
                    still_kept: &mine.keeps,
                    words: &words,
                };
                // A row of the chain record says nothing of whom it keeps.
                if !mine.keeps.is_empty() && !other.keeps.is_empty() && contest.is_contested() {
                    contested = true;
                    break;
                }
            }
            out.push(Followed {
                to,
                maker: mine.maker,
                at_ms: mine.rank.hlc_physical_ms,
                retired_code: !mine.carries,
                contested,
            });
        }
        Ok(out)
    }

    /// The devices `mine` names, without those that the last replacement this device
    /// itself followed on from it leaves out.
    ///
    /// A device removed later is one no word of may bring `mine` down.
    fn still_kept(
        conn: &Connection,
        mine: &Replacement,
        own: &OwnChoices,
    ) -> rusqlite::Result<BTreeSet<Id>> {
        let mut kept = mine.keeps.clone();
        let mut at = mine.to;
        let mut seen = BTreeSet::from([at]);
        while let Some(next) = own.of.get(&at).filter(|next| seen.insert(**next)) {
            let (named, _) =
                payload_of(conn, next)?.map_or_else(Default::default, |p| roster_of(&p));
            if !named.is_empty() {
                kept = mine.keeps.intersection(&named).copied().collect();
            }
            at = *next;
        }
        Ok(kept)
    }

    /// What this device followed: its own first words, and the replacements that lead to
    /// the identity it holds where it has not said a word.
    ///
    /// A device paired after a replacement, and a vault restored from the code, hold an
    /// identity they never said they followed. Whoever let them in stood behind it.
    pub(super) fn own_choices(
        &self,
        conn: &Connection,
        genesis: &Id,
    ) -> rusqlite::Result<OwnChoices> {
        let steps = self.steps_to_own_identity(conn, genesis)?;
        let placed = steps.is_some();
        let mut of: BTreeMap<Id, Id> = steps.into_iter().flatten().collect();
        let me = self.keychain.device_id();
        let mut stmt = conn.prepare(
            "SELECT from_identity_id, to_identity_id FROM identity_follows WHERE device_id = ?1",
        )?;
        let said = stmt
            .query_map([&me[..]], |r| {
                Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        of.extend(
            said.iter()
                .filter_map(|(from, to)| Some((to16(from)?, to16(to)?))),
        );
        Ok(OwnChoices { of, placed })
    }

    /// Each replacement from `genesis` to the identity this device holds, as
    /// `(from, to)`; `None` where one of them is not here yet.
    fn steps_to_own_identity(
        &self,
        conn: &Connection,
        genesis: &Id,
    ) -> rusqlite::Result<Option<Vec<(Id, Id)>>> {
        let mut at = self.keychain.identity_id();
        let mut seen = BTreeSet::from([at]);
        let mut steps = Vec::new();
        let mut before = conn.prepare(
            "SELECT from_identity_id FROM identity_transitions WHERE to_identity_id = ?1",
        )?;
        while at != *genesis {
            let from: Option<Vec<u8>> = before.query_row([&at[..]], |r| r.get(0)).optional()?;
            let Some(from) = from.as_deref().and_then(to16).filter(|id| seen.insert(*id)) else {
                return Ok(None);
            };
            steps.push((from, at));
            at = from;
        }
        steps.reverse();
        Ok(Some(steps))
    }

    /// Tell the account which replacements this device followed, once for each identity
    /// that was replaced.
    ///
    /// Said for the whole way to the identity it holds, so a device that was updated says
    /// at once what it had followed before there was such a word, and a device paired
    /// later stands behind what its sponsor followed.
    pub(super) fn say_what_it_follows(&self, tx: &Transaction<'_>) -> rusqlite::Result<()> {
        #[cfg(test)]
        if self.keychain.is_older_build() {
            return Ok(());
        }
        let genesis = self.fold_anchor(tx)?.0;
        let Some(steps) = self.steps_to_own_identity(tx, &genesis)? else {
            return Ok(());
        };
        let me = self.keychain.device_id();
        for (from, to) in steps {
            let said: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM identity_follows
                                WHERE from_identity_id = ?1 AND device_id = ?2)",
                params![&from[..], &me[..]],
                |r| r.get(0),
            )?;
            if said {
                continue;
            }
            let now_ms = self.clock.now_ms();
            // The one vault-meta key every device has, whichever replacement it followed.
            let seal_under = self.revocation_key(tx, now_ms)?;
            let seq = self.next_seq_tx(tx, &META_STREAM)?;
            let word = IdentityFollowPayload {
                from_identity_id: from,
                to_identity_id: to,
                unknown: sunrise_domain::Unknowns::new(),
            };
            Self::record_follow(tx, &me, seq, &word)?;
            self.emit_control_op(
                tx,
                &InnerOp::IdentityFollow(word),
                now_ms,
                Some(&seal_under),
            )?;
        }
        Ok(())
    }

    /// Take another device's word on what it followed, and move to the replacement that
    /// decides for, if it does.
    pub(super) fn hear_follow(
        &self,
        tx: &Transaction<'_>,
        sender: &Id,
        seq: u64,
        word: &IdentityFollowPayload,
    ) -> rusqlite::Result<()> {
        let before = self.chain_identities(tx)?;
        if Self::record_follow(tx, sender, seq, word)? && self.chain_identities(tx)? != before {
            self.follow_the_chain(tx, &before)?;
        }
        Ok(())
    }

    /// Keep `word` where it is `device`'s **first** on that identity: the one at the
    /// lowest `seq` of its own log. Returns whether it is now what `device` says.
    ///
    /// The log cannot be written into below its end, so a removed device cannot bring an
    /// earlier word than the one the account heard, and a relay that holds the first back
    /// only delays it.
    pub(super) fn record_follow(
        tx: &Transaction<'_>,
        device: &Id,
        seq: u64,
        word: &IdentityFollowPayload,
    ) -> rusqlite::Result<bool> {
        let changed = tx.execute(
            "INSERT INTO identity_follows (from_identity_id, device_id, to_identity_id, seq)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (from_identity_id, device_id) DO UPDATE
             SET to_identity_id = excluded.to_identity_id, seq = excluded.seq
             WHERE excluded.seq < identity_follows.seq",
            params![
                &word.from_identity_id[..],
                &device[..],
                &word.to_identity_id[..],
                i64::try_from(seq).unwrap_or(i64::MAX),
            ],
        )?;
        Ok(changed > 0)
    }

    /// Bring everything that hangs on the account's identity in step with the chain,
    /// where it was `before`.
    ///
    /// The roster of each replacement that is on the chain now and was not is applied in
    /// order. One that lost at first was stored and its roster was not applied, so the
    /// devices it certified are recorded when it wins.
    pub(super) fn follow_the_chain(
        &self,
        tx: &Transaction<'_>,
        before: &[(Id, [u8; 32])],
    ) -> rusqlite::Result<()> {
        let had: BTreeSet<Id> = before.iter().map(|(id, _)| *id).collect();
        self.recompute_identity_head(tx)?;
        let chain = self.chain_identities(tx)?;
        // Every replacement of an identity that was not known before can be judged now.
        for (id, id_s_pub) in chain.iter().filter(|(id, _)| !had.contains(id)) {
            Self::purge_unverifiable_siblings(tx, id, id_s_pub)?;
        }
        // Which rows of the ledger are the account identity's depends on the head
        // (ADR-0058 §3).
        self.refold_device_revocations(tx)?;
        for (at, (id, _)) in chain.iter().enumerate().skip(1) {
            if !had.contains(id) {
                Self::apply_roster_of(tx, &chain, at)?;
            }
        }
        if before
            .iter()
            .any(|(id, _)| !chain.iter().any(|(on, _)| on == id))
        {
            tracing::warn!(
                ev = "core.identity.replacement_changed",
                head_h = hex_short(&chain[chain.len() - 1].0),
                "more of the account's devices followed another replacement of the account \
                 identity, so this device left the one it had followed"
            );
            self.read_certs_again(tx, &chain, &had)?;
        }
        Ok(())
    }

    /// Apply the certificates in the log that an identity on `chain` issued which was not
    /// in `had`. They were refused while this device followed another replacement.
    fn read_certs_again(
        &self,
        tx: &Transaction<'_>,
        chain: &[(Id, [u8; 32])],
        had: &BTreeSet<Id>,
    ) -> rusqlite::Result<()> {
        let place = |id: &Id| chain.iter().position(|(on, _)| on == id);
        let signers = self
            .device_signing_keys(tx)
            .map_err(|_| rusqlite::Error::InvalidQuery)?;
        let logged: Vec<(Vec<u8>, Vec<u8>)> = tx
            .prepare(
                "SELECT o.envelope, d.identity_id FROM ops o
                 JOIN devices d ON d.device_id = o.device_id
                 WHERE o.stream_id = ?1 AND o.inner_kind = 'device.cert'
                   AND d.identity_id IS NOT NULL
                 ORDER BY o.device_id, o.seq",
            )?
            .query_map([&META_STREAM[..]], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (envelope, under) in logged {
            let Some(op @ InnerOp::DeviceCertPublish(_)) = self.open_logged_op(&signers, &envelope)
            else {
                continue;
            };
            let InnerOp::DeviceCertPublish(bytes) = &op else {
                continue;
            };
            let issued_at = DeviceCert::from_cbor(bytes).ok().and_then(|cert| {
                chain
                    .iter()
                    .position(|(id, key)| cert.verify_binding(key, id).is_ok())
                    .filter(|at| !had.contains(&chain[*at].0))
            });
            let held_at = to16(&under).as_ref().and_then(place);
            let Ok(env) = sunrise_crypto::decode_envelope(&envelope) else {
                continue;
            };
            // One issued under the identity the device is recorded with is later than the
            // roster of that identity, which is what recorded it.
            if issued_at.is_some() && issued_at >= held_at {
                self.try_control_op(
                    tx,
                    &op,
                    &env.device_id,
                    env.hlc,
                    self.clock.now_ms(),
                    env.epoch,
                )?;
            }
        }
        Ok(())
    }

    /// [`Self::apply_roster`] with the roster of `chain[at]`.
    pub(super) fn apply_roster_of(
        tx: &Transaction<'_>,
        chain: &[(Id, [u8; 32])],
        at: usize,
    ) -> rusqlite::Result<()> {
        let to = &chain[at].0;
        if let Some(payload) = payload_of(tx, to)? {
            if let Ok(InnerOp::IdentityTransition(p)) = decode_inner_op(&payload) {
                let later: BTreeSet<Id> = chain[at + 1..].iter().map(|(id, _)| *id).collect();
                Self::apply_roster(tx, &p.roster, to, &later)?;
            }
        }
        Ok(())
    }
}

/// The payload of the transition to `to`.
fn payload_of(conn: &Connection, to: &Id) -> rusqlite::Result<Option<Vec<u8>>> {
    conn.prepare("SELECT payload FROM identity_transitions WHERE to_identity_id = ?1")?
        .query_row([&to[..]], |r| r.get(0))
        .optional()
}

/// The first word of each device on what replaced `from`.
fn first_words(conn: &Connection, from: &Id) -> rusqlite::Result<BTreeMap<Id, Id>> {
    let mut stmt = conn.prepare(
        "SELECT device_id, to_identity_id FROM identity_follows WHERE from_identity_id = ?1",
    )?;
    let rows = stmt
        .query_map([&from[..]], |r| {
            Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .iter()
        .filter_map(|(device, to)| Some((to16(device)?, to16(to)?)))
        .collect())
}
