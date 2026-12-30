//! Which of several replacements of one account identity this device follows (ADR-0089).
//!
//! Whoever holds the secret of an identity can sign a replacement of it, a device that was
//! removed among them. Everything in such a replacement is its maker's to choose, and a
//! removed device can write removals as well as anybody. So a device does not try to work
//! out which of two is honest. It keeps the one it has, and tells the person of the other.
//!
//! | Rule | Where |
//! |---|---|
//! | What a device follows is stored once, and read from there alone | [`Engine::next_identity`] |
//! | It has what it made, or what its sponsor or its code gave it | [`Engine::steps_to_own_identity`] |
//! | Else it takes the first that arrived | [`takes`] |
//! | It takes none whose maker it knows to be removed | [`takes`] |
//! | Only the person changes it | [`Engine::follow_identity`] |

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{params, Connection, OptionalExtension, Transaction};
use sunrise_crypto::identity_transition::{IdentityTransitionBody, IdentityTransitionSigs};
use sunrise_crypto::{verify_identity_transition, DeviceCert};
use sunrise_id::{EntityKind, EntityRef};
use sunrise_storage::Db;

use super::identity::SIBLING_ORDER_DESC;
use super::notify::name_of;
use super::{Engine, EngineError, META_STREAM};
use crate::alerts::{Removal, RemovedBy};
use crate::bytes::{hex_short, to16, to32, to64};
use crate::commands::CommandResult;
use crate::inner_op::{decode_inner_op, InnerOp};
use crate::queries::IdentitySide;

/// `identity_id`, or `device_id`.
type Id = [u8; 16];
/// An identity and its signing key.
type Known = (Id, [u8; 32]);

/// How many replacements of one identity a person is shown. A removed device can sign any
/// number of them.
const MAX_SHOWN: usize = 8;

/// The person was shown it.
const ANSWERED: i64 = 1;
/// They were told then that its maker was removed.
const SAW_IT_REMOVED: i64 = 2;
/// They were asked again about a removal by its list, while its maker counted as removed
/// here. That is done once.
const ASKED_THOUGH_REMOVED: i64 = 8;

/// How many removals by one device on the list of a side the person is asked about once
/// they chose. The limit is each device's own, so a removed device cannot use up the
/// question about an honest one's.
pub(super) const MAX_ASKED: usize = 8;

/// A removal by a device on the list of a side, which does not count here.
struct NotCounted {
    device: Id,
    by: Id,
    /// Whether a new question is due for it: [`asks_again`].
    asks: bool,
}

/// **Whether a removal is asked about after the person chose**: they were not shown it
/// then, and were shown fewer than [`MAX_ASKED`] by the same device.
///
/// It is one of a device *by* a device. A removed device could else name the ones that an
/// honest one is about to remove.
const fn asks_again(shown: bool, shown_by_the_same: usize) -> bool {
    !shown && shown_by_the_same < MAX_ASKED
}

/// A replacement that this device could take, in the order they arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Offered {
    to: Id,
    maker: Id,
}

/// **The replacement a device takes that follows none of `offered`: the first that
/// arrived, and none whose maker it knows to be removed.** It waits where that leaves
/// none. What it made itself it takes whatever anybody says of it.
fn takes(offered: &[Offered], me: &Id, removed: &BTreeSet<Id>) -> Option<Id> {
    offered
        .iter()
        .find(|o| o.maker == *me || !removed.contains(&o.maker))
        .map(|o| o.to)
}

/// The way from `start` that `next` gives. It ends, because no identity comes twice.
fn way<T: Copy, E>(
    start: T,
    id: impl Fn(&T) -> Id,
    mut next: impl FnMut(&T) -> Result<Option<T>, E>,
) -> Result<Vec<T>, E> {
    let mut seen = BTreeSet::from([id(&start)]);
    let mut way = vec![start];
    while let Some(to) = next(way.last().expect("it starts non-empty"))? {
        if !seen.insert(id(&to)) {
            break;
        }
        way.push(to);
    }
    Ok(way)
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
}

/// The columns [`replacement`] reads.
const COLUMNS: &str = "to_identity_id, to_id_s_pub, to_id_d_pub, roster_digest, shares_digest,
     prev_sig, next_sig";

/// The successor in a row of [`COLUMNS`], where `from` signed it. `None` for a row nobody
/// can have signed.
fn replacement(r: &rusqlite::Row<'_>, from: &Known) -> rusqlite::Result<Option<Known>> {
    let blob = |i: usize| r.get::<_, Vec<u8>>(i);
    let row: Vec<Vec<u8>> = (0..7).map(blob).collect::<Result<_, _>>()?;
    Ok((|| {
        let body = IdentityTransitionBody {
            from_identity_id: from.0,
            to_identity_id: to16(&row[0])?,
            to_id_s_pub: to32(&row[1])?,
            to_id_d_pub: to32(&row[2])?,
            roster_digest: to32(&row[3])?,
            shares_digest: to32(&row[4])?,
        };
        let sigs = IdentityTransitionSigs {
            prev_sig: to64(&row[5])?,
            next_sig: to64(&row[6])?,
        };
        verify_identity_transition(&body, &from.1, &sigs).ok()?;
        Some((body.to_identity_id, body.to_id_s_pub))
    })())
}

/// The replacement of `from` by `to`, where `from` signed it.
fn replacement_to(conn: &Connection, from: &Known, to: &Id) -> rusqlite::Result<Option<Known>> {
    conn.prepare(&format!(
        "SELECT {COLUMNS} FROM identity_transitions
         WHERE from_identity_id = ?1 AND to_identity_id = ?2"
    ))?
    .query_row(params![&from.0[..], &to[..]], |r| replacement(r, from))
    .optional()
    .map(Option::flatten)
}

/// The identity that `to` replaced.
fn replaced_by(conn: &Connection, to: &Id) -> rusqlite::Result<Option<Id>> {
    let from: Option<Vec<u8>> = conn
        .prepare("SELECT from_identity_id FROM identity_transitions WHERE to_identity_id = ?1")?
        .query_row([&to[..]], |r| r.get(0))
        .optional()?;
    Ok(from.as_deref().and_then(to16))
}

/// The replacement of `from` that is stored as followed.
fn stored_choice(conn: &Connection, from: &Id) -> rusqlite::Result<Option<Id>> {
    let to: Option<Vec<u8>> = conn
        .prepare("SELECT to_identity_id FROM identity_choices WHERE from_identity_id = ?1")?
        .query_row([&from[..]], |r| r.get(0))
        .optional()?;
    Ok(to.as_deref().and_then(to16))
}

/// Over a `device_revoke_ops` row aliased `r`: it is a removal of another device, and its
/// maker has not taken it back.
const IN_FORCE: &str = "r.kind = 'revoke' AND r.sender != r.revoked_device_id
     AND NOT EXISTS (
         SELECT 1 FROM device_revoke_ops w
         WHERE w.kind = 'withdraw' AND w.revoked_device_id = r.revoked_device_id
           AND w.sender = r.sender
           AND (w.authority_identity_id IS NULL) = (r.authority_identity_id IS NULL)
           AND (w.op_hlc_ms, w.op_hlc_logical) > (r.op_hlc_ms, r.op_hlc_logical))";

/// Whether a removal of `device` is stored that its maker has not taken back.
fn is_named_removed(conn: &Connection, device: &Id) -> rusqlite::Result<bool> {
    conn.query_row(
        &format!(
            "SELECT EXISTS (SELECT 1 FROM device_revoke_ops r
                            WHERE r.revoked_device_id = ?1 AND {IN_FORCE})"
        ),
        [&device[..]],
        |r| r.get(0),
    )
}

impl Engine {
    /// The replacement of `from` that this device follows, with its signing key.
    ///
    /// `steps` is the way to the identity this device holds, for a vault that has not
    /// stored it yet.
    pub(super) fn next_identity(
        conn: &Connection,
        from: &Known,
        steps: &[(Id, Id)],
    ) -> rusqlite::Result<Option<Known>> {
        let to = stored_choice(conn, &from.0)?
            .or_else(|| steps.iter().find(|(f, _)| *f == from.0).map(|(_, to)| *to));
        to.map_or(Ok(None), |to| replacement_to(conn, from, &to))
    }

    /// The identities from `genesis` that this device follows.
    pub(super) fn followed_way(
        &self,
        conn: &Connection,
        genesis: Known,
    ) -> rusqlite::Result<Vec<Known>> {
        let steps = self
            .steps_to_own_identity(conn, &genesis.0)?
            .unwrap_or_default();
        way(
            genesis,
            |known| known.0,
            |from| Self::next_identity(conn, from, &steps),
        )
    }

    /// Store what this device follows as far as it goes now: the way to the identity it
    /// holds, and then what it takes of the replacements that are here.
    pub(super) fn store_choices(&self, tx: &Transaction<'_>) -> rusqlite::Result<()> {
        let genesis = self.fold_anchor(tx)?;
        // A device paired after a replacement holds the new identity before it has that
        // replacement. Until then one of the first identity can be one its sponsor never
        // followed.
        let Some(steps) = self.steps_to_own_identity(tx, &genesis.0)? else {
            return Ok(());
        };
        let mut choose = tx.prepare(
            "INSERT OR IGNORE INTO identity_choices (from_identity_id, to_identity_id)
             VALUES (?1, ?2)",
        )?;
        for (from, to) in steps {
            choose.execute(params![&from[..], &to[..]])?;
        }
        let me = self.keychain.device_id();
        loop {
            let chain = self.followed_way(tx, genesis)?;
            let at = chain.last().expect("it starts non-empty");
            if stored_choice(tx, &at.0)?.is_some() {
                return Ok(());
            }
            let mut offered = Self::offered(tx, &at.0)?;
            offered.retain(|o| !chain.iter().any(|(id, _)| *id == o.to));
            let mut removed = BTreeSet::new();
            for maker in offered.iter().map(|o| o.maker).collect::<BTreeSet<_>>() {
                if self.is_known_to_be_removed(tx, &maker)? {
                    removed.insert(maker);
                }
            }
            // One that arrived before what it replaces was stored unproven.
            let to = loop {
                let Some(to) = takes(&offered, &me, &removed) else {
                    return Ok(());
                };
                if replacement_to(tx, at, &to)?.is_some() {
                    break to;
                }
                offered.retain(|o| o.to != to);
            };
            choose.execute(params![&at.0[..], &to[..]])?;
        }
    }

    /// The stored replacements of `from`, in the order they arrived.
    fn offered(conn: &Connection, from: &Id) -> rusqlite::Result<Vec<Offered>> {
        let rows = conn
            .prepare(&format!(
                "SELECT to_identity_id, emitter_device_id FROM identity_transitions
                 WHERE from_identity_id = ?1 ORDER BY arrived, {SIBLING_ORDER_DESC}"
            ))?
            .query_map([&from[..]], |r| {
                Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .iter()
            .filter_map(|(to, maker)| {
                Some(Offered {
                    to: to16(to)?,
                    maker: to16(maker)?,
                })
            })
            .collect())
    }

    /// Whether any removal this device ever believed names `device`.
    pub(super) fn is_known_to_be_removed(
        &self,
        conn: &Connection,
        device: &Id,
    ) -> rusqlite::Result<bool> {
        Ok(self.is_revoked(conn, device)? || self.is_read_bounded(conn, device)?)
    }

    /// Follow the way that leads to `to` instead of the one this device follows: **the
    /// person's choice, and the only thing that changes one.**
    ///
    /// # Errors
    /// [`EngineError::NotFound`] where no replacement that the account's identities signed
    /// leads to `to`, and storage failures.
    pub(super) fn follow_identity(
        &self,
        db: &mut Db,
        to: EntityRef,
        shown: &[EntityRef],
    ) -> Result<CommandResult, EngineError> {
        let target = *to.bytes();
        let unknown = || EngineError::NotFound(format!("identity {}", hex_short(&target)));
        let left_one = db
            .with_tx(|tx| {
                let before = self.chain_identities(tx)?;
                let mut steps = Vec::new();
                let mut at = target;
                while let Some(from) = replaced_by(tx, &at)?.filter(|_| at != before[0].0) {
                    if steps.iter().any(|(_, to)| *to == at) {
                        break;
                    }
                    steps.push((from, at));
                    at = from;
                }
                let mut on = before[0];
                if at != on.0 || steps.is_empty() {
                    return Err(rusqlite::Error::QueryReturnedNoRows);
                }
                let left = before.iter().map(|(id, _)| *id);
                // Nothing was listed as not counted of the ones that were followed.
                let was_followed: BTreeSet<Id> = left.clone().collect();
                let shown: BTreeSet<Id> = shown.iter().map(|side| *side.bytes()).collect();
                let answered: BTreeSet<Id> = left.chain([target]).chain(shown.clone()).collect();
                for (from, to) in steps.into_iter().rev() {
                    on = replacement_to(tx, &on, &to)?
                        .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
                    if to != target && stored_choice(tx, &from)? == Some(to) {
                        continue;
                    }
                    tx.execute(
                        "INSERT OR REPLACE INTO identity_choices
                         (from_identity_id, to_identity_id) VALUES (?1, ?2)",
                        params![&from[..], &to[..]],
                    )?;
                }
                for id in answered {
                    self.answer(tx, &id, was_followed.contains(&id), shown.contains(&id))?;
                }
                tracing::warn!(
                ev = "core.identity.replacement_chosen",
                head_h = hex_short(&target),
                "the person chose which replacement of the account identity this device follows"
            );
                self.follow_the_chain(tx, &before)?;
                let after = self.chain_identities(tx)?;
                Ok(before
                    .iter()
                    .any(|(id, _)| !after.iter().any(|(on, _)| on == id)))
            })
            .map_err(|e| match e {
                sunrise_storage::DbError::Sqlite(rusqlite::Error::QueryReturnedNoRows) => unknown(),
                other => EngineError::Storage(other),
            })?;
        Ok(CommandResult::new(
            EntityRef::new(EntityKind::Identity, target),
            None,
            [0u8; 16],
            0,
        )
        // A code made while this device followed the other opens nothing now.
        .with_recovery_code_retired(left_one))
    }

    /// The person chose, and need not be asked about the replacement by `to` as such. What
    /// is known of it counts as told only where it was `shown`.
    fn answer(
        &self,
        tx: &Transaction<'_>,
        to: &Id,
        followed: bool,
        shown: bool,
    ) -> rusqlite::Result<()> {
        let stored: Option<(Vec<u8>, Vec<u8>, i64)> = tx
            .prepare(
                "SELECT emitter_device_id, payload, answered FROM identity_transitions
                 WHERE to_identity_id = ?1",
            )?
            .query_row([&to[..]], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let Some((Some(maker), payload, before)) = stored.map(|(m, p, a)| (to16(&m), p, a)) else {
            return Ok(());
        };
        let mut answer = ANSWERED | (before & ASKED_THOUGH_REMOVED);
        if shown && self.somebody_removed(tx, &maker)? {
            answer |= SAW_IT_REMOVED;
        }
        if shown && !followed {
            let shown = self.not_counted_here(tx, to, &maker, &payload)?;
            if before > 0
                && shown.iter().any(|r| r.asks)
                && self.is_known_to_be_removed(tx, &maker)?
            {
                answer |= ASKED_THOUGH_REMOVED;
            }
            for removal in shown.iter().take(MAX_SHOWN) {
                tx.execute(
                    "INSERT OR IGNORE INTO identity_removals_shown
                     (to_identity_id, removed_by, device_id) VALUES (?1, ?2, ?3)",
                    params![&to[..], &removal.by[..], &removal.device[..]],
                )?;
            }
        }
        tx.execute(
            "UPDATE identity_transitions SET answered = ?2 WHERE to_identity_id = ?1",
            params![&to[..], answer],
        )?;
        Ok(())
    }

    /// The replacements this device follows, in order, for a person to read.
    pub(super) fn followed_replacements(
        &self,
        conn: &Connection,
    ) -> rusqlite::Result<Vec<Followed>> {
        let mut stmt = conn.prepare(
            "SELECT emitter_device_id, hlc_physical_ms, payload
             FROM identity_transitions WHERE to_identity_id = ?1",
        )?;
        let chain = self.chain_identities(conn)?;
        let rows = chain.iter().skip(1).map(|(to, _)| {
            stmt.query_row([&to[..]], |r| {
                let payload: Vec<u8> = r.get(2)?;
                Ok(Followed {
                    to: *to,
                    maker: to16(&r.get::<_, Vec<u8>>(0)?).unwrap_or_default(),
                    at_ms: r.get(1)?,
                    retired_code: !carries(&payload),
                })
            })
        });
        rows.collect()
    }

    /// **The replacements that compete with one this device follows, and those it waits
    /// with**, for the person to choose from, each beside the one that is followed; and
    /// how many more there are. One that was answered stays, as the way back.
    ///
    /// Every one is of an identity on the chain, whose signature was checked when it was
    /// stored. Of each identity [`MAX_SHOWN`] are listed that the person was not shown
    /// yet, and as many that they were. The first of each maker comes before others, and
    /// then **the maker that this device has known longest**: a removed device can make up
    /// any number of makers, and only one from before an honest one joined comes before it.
    pub(crate) fn identity_sides(
        &self,
        conn: &Connection,
    ) -> rusqlite::Result<(Vec<IdentitySide>, usize)> {
        let mut rivals = conn.prepare(
            "SELECT to_identity_id FROM (
                 SELECT *, row_number() OVER (PARTITION BY answered > 0
                     ORDER BY nth, known IS NULL, known, arrived, to_identity_id) AS place
                 FROM (SELECT t.to_identity_id, t.answered, t.arrived, d.rowid AS known,
                              row_number() OVER (PARTITION BY t.answered > 0, t.emitter_device_id
                                  ORDER BY t.arrived, t.to_identity_id) AS nth
                       FROM identity_transitions t
                       LEFT JOIN devices d ON d.device_id = t.emitter_device_id
                       WHERE t.from_identity_id = ?1 AND t.to_identity_id IS NOT ?2))
             WHERE place <= ?3 ORDER BY answered > 0, place",
        )?;
        let mut count = conn.prepare(
            "SELECT count(*) FROM identity_transitions
             WHERE from_identity_id = ?1 AND to_identity_id IS NOT ?2",
        )?;
        let chain = self.chain_identities(conn)?;
        let limit = i64::try_from(MAX_SHOWN).unwrap_or(i64::MAX);
        let (mut out, mut more) = (Vec::new(), 0);
        for (at, (from, _)) in chain.iter().enumerate() {
            let followed = chain.get(at + 1).map(|(to, _)| *to);
            let but = followed.map(|f| f.to_vec());
            let found = rivals
                .query_map(params![&from[..], but, limit], |r| r.get::<_, Vec<u8>>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if found.is_empty() {
                continue;
            }
            let all: i64 = count.query_row(params![&from[..], but], |r| r.get(0))?;
            more += usize::try_from(all).unwrap_or(0) - found.len();
            if let Some(to) = followed {
                out.push(self.identity_side(conn, from, &to, true)?);
            }
            for to in found {
                let to = to16(&to).unwrap_or_default();
                out.push(self.identity_side(conn, from, &to, false)?);
            }
        }
        Ok((out, more))
    }

    /// What a person is told of the replacement of `from` by `to`.
    fn identity_side(
        &self,
        conn: &Connection,
        from: &Id,
        to: &Id,
        followed: bool,
    ) -> rusqlite::Result<IdentitySide> {
        let (maker, made_at, payload, answer): (Vec<u8>, i64, Vec<u8>, i64) = conn.query_row(
            "SELECT emitter_device_id, hlc_physical_ms, payload, answered
             FROM identity_transitions WHERE to_identity_id = ?1",
            [&to[..]],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        let maker = to16(&maker).unwrap_or_default();
        let mine = maker == self.keychain.device_id();
        let roster = roster_of(&payload);
        // The maker writes the names in the roster, so only one that this device has from
        // elsewhere is said.
        let mut devices = Vec::new();
        for id in &roster {
            if name_of(conn, id)?.is_some() {
                devices.push(self.described(conn, id)?);
            }
        }
        let known: Option<(Option<i64>, bool)> = conn
            .query_row(
                "SELECT first_heard_ms, admitted_after_revocation FROM devices
                 WHERE device_id = ?1",
                [&maker[..]],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let removed = self.somebody_removed(conn, &maker)?;
        // Of the list in force every removal that can count does.
        let not_counted = if followed {
            Vec::new()
        } else {
            self.not_counted_here(conn, to, &maker, &payload)?
        };
        let shown = &not_counted[..not_counted.len().min(MAX_SHOWN)];
        let removals_answered: i64 = conn.query_row(
            "SELECT count(*) FROM identity_removals_shown WHERE to_identity_id = ?1",
            [&to[..]],
            |r| r.get(0),
        )?;
        // Of a maker that counts as removed here one more question is allowed. It is most
        // likely the removed device. But a removed device can also remove an honest one, and
        // where this device follows its list that counts.
        let asks = not_counted.iter().any(|r| r.asks)
            && (answer & ASKED_THOUGH_REMOVED == 0
                || !self.is_known_to_be_removed(conn, &maker)?);
        let removal = if removed {
            self.removal_of(conn, &maker)?
        } else {
            Removal::default()
        };
        let mark = self.mark_of(
            conn,
            &maker,
            &[&to[..], &[u8::from(followed), u8::from(removed)]].concat(),
            shown,
        )?;
        Ok(IdentitySide {
            replaced_identity_id: *from,
            identity_id: *to,
            maker,
            maker_name: name_of(conn, &maker)?,
            maker_short_id: self.short_id(conn, &maker)?,
            maker_removed: removed,
            maker_removed_by: removal.by,
            maker_removed_here: removal.here,
            remover_removed: removal.remover_removed,
            maker_is_this_device: mine,
            maker_first_heard_ms: known
                .and_then(|(at, _)| u64::try_from(at?).ok())
                .filter(|at| *at > 0),
            maker_new_after_removal: !mine && known.is_some_and(|(_, late)| late),
            made_at_ms: u64::try_from(made_at).unwrap_or(0),
            removals_not_shown: not_counted.len() - shown.len(),
            removals: self.by_remover(conn, &maker, shown)?,
            mark,
            removals_answered: usize::try_from(removals_answered).unwrap_or(0),
            names_this_device: roster.contains(&self.keychain.device_id()),
            unknown_devices: roster.len() - devices.len(),
            devices,
            followed,
            answered: if followed {
                answer == 0 || !removed || answer & SAW_IT_REMOVED != 0
            } else {
                answer > 0 && !asks
            },
        })
    }

    /// [`IdentitySide::mark`] of a side by `maker`. The rest that is told of one is fixed by
    /// its identity, but for names and for when this device first heard of the maker.
    fn mark_of(
        &self,
        conn: &Connection,
        maker: &Id,
        side: &[u8],
        removals: &[NotCounted],
    ) -> rusqlite::Result<String> {
        let mut facts = blake3::Hasher::new();
        facts.update(side);
        // Every part has a fixed length, so no two sets of facts read alike.
        match self.remover_of(conn, maker)? {
            Some(by) => facts
                .update(&by)
                .update(&[1, u8::from(is_named_removed(conn, &by)?)]),
            None => facts.update(&[0; 18]),
        };
        let pairs: BTreeSet<(Id, Id)> = removals.iter().map(|r| (r.by, r.device)).collect();
        for (by, device) in pairs {
            facts.update(&by).update(&device);
        }
        Ok(facts.finalize().to_hex()[..16].to_owned())
    }

    /// Whether anybody removed `device`, and it is not this one: a removal that this device
    /// believes, or one that is stored. While it follows another list than the remover it
    /// does not count that one's removals (ADR-0041 §Decision 4), and the person has to
    /// know of them.
    fn somebody_removed(&self, conn: &Connection, device: &Id) -> rusqlite::Result<bool> {
        Ok(*device != self.keychain.device_id()
            && (self.is_known_to_be_removed(conn, device)? || is_named_removed(conn, device)?))
    }

    /// What `maker` or a device on its list removed, where that does not count here: this
    /// device goes by another list than `to`'s, and may still give those its keys. Of one
    /// that made another side it is said there.
    ///
    /// What is to be asked about comes first, then **the first removal of each device before
    /// others**, by the maker, and then by those this device has known longest: a removed
    /// device can remove any number of devices that it made up.
    fn not_counted_here(
        &self,
        conn: &Connection,
        to: &Id,
        maker: &Id,
        payload: &[u8],
    ) -> rusqlite::Result<Vec<NotCounted>> {
        let mut on_the_list = roster_of(payload);
        on_the_list.push(*maker);
        let removals: Vec<(Vec<u8>, Vec<u8>, bool, i64)> = conn
            .prepare(&format!(
                "SELECT r.revoked_device_id, r.sender,
                        EXISTS (SELECT 1 FROM identity_removals_shown s
                                WHERE s.to_identity_id = ?1 AND s.removed_by = r.sender
                                  AND s.device_id = r.revoked_device_id),
                        (SELECT count(*) FROM identity_removals_shown s
                         WHERE s.to_identity_id = ?1 AND s.removed_by = r.sender)
                 FROM (SELECT DISTINCT r.revoked_device_id, r.sender
                       FROM device_revoke_ops r WHERE {IN_FORCE}) r
                 LEFT JOIN devices d ON d.device_id = r.revoked_device_id
                 LEFT JOIN devices b ON b.device_id = r.sender
                 WHERE r.revoked_device_id NOT IN (
                     SELECT t.emitter_device_id FROM identity_transitions t
                     JOIN identity_transitions this
                       ON this.from_identity_id = t.from_identity_id
                     WHERE this.to_identity_id = ?1)
                 ORDER BY r.sender IS NOT ?2, b.rowid IS NULL, b.rowid, r.sender,
                          d.rowid IS NULL, d.rowid, r.revoked_device_id"
            ))?
            .query_map(params![&to[..], &maker[..]], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut out = Vec::new();
        let mut nth: BTreeMap<(bool, Id), usize> = BTreeMap::new();
        for (device, by, shown, shown_by_the_same) in removals {
            let (Some(device), Some(by)) = (to16(&device), to16(&by)) else {
                continue;
            };
            if on_the_list.contains(&by) && !self.is_known_to_be_removed(conn, &device)? {
                let before = usize::try_from(shown_by_the_same).unwrap_or(usize::MAX);
                let asks = asks_again(shown, before);
                let place = nth.entry((asks, by)).or_default();
                out.push((!asks, *place, NotCounted { device, by, asks }));
                *place += 1;
            }
        }
        out.sort_by_key(|(told, place, _)| (*told, *place));
        Ok(out.into_iter().map(|(_, _, removal)| removal).collect())
    }

    /// `removals` as a person is told of them, by who made them.
    fn by_remover(
        &self,
        conn: &Connection,
        maker: &Id,
        removals: &[NotCounted],
    ) -> rusqlite::Result<Vec<RemovedBy>> {
        let mut out: Vec<(Id, RemovedBy)> = Vec::new();
        for removal in removals {
            let device = self.described(conn, &removal.device)?;
            if let Some((_, by)) = out.iter_mut().find(|(by, _)| *by == removal.by) {
                by.devices.push(device);
                continue;
            }
            let by = RemovedBy {
                by: self.described(conn, &removal.by)?,
                by_maker: removal.by == *maker,
                devices: vec![device],
            };
            out.push((removal.by, by));
        }
        Ok(out.into_iter().map(|(_, by)| by).collect())
    }

    /// Who removed `device`, and whether that one was removed as well.
    ///
    /// Read from every removal that is stored, and not only from those that count here. Of
    /// two devices that removed each other only the one that was heard first counts, and
    /// the person has to know of both.
    fn removal_of(&self, conn: &Connection, device: &Id) -> rusqlite::Result<Removal> {
        let Some(by) = self.remover_of(conn, device)? else {
            return Ok(Removal::default());
        };
        let here = by == self.keychain.device_id();
        Ok(Removal {
            by: if here {
                None
            } else {
                Some(self.described(conn, &by)?)
            },
            here,
            remover_removed: is_named_removed(conn, &by)?,
        })
    }

    /// The device that removed `device`: this one, or the first of the others.
    fn remover_of(&self, conn: &Connection, device: &Id) -> rusqlite::Result<Option<Id>> {
        let me = self.keychain.device_id();
        let by: Option<Vec<u8>> = conn
            .query_row(
                "SELECT sender FROM device_revoke_ops
                 WHERE revoked_device_id = ?1 AND kind = 'revoke'
                 ORDER BY sender IS NOT ?2, op_hlc_ms, op_hlc_logical, sender LIMIT 1",
                params![&device[..], &me[..]],
                |r| r.get(0),
            )
            .optional()?;
        Ok(by.as_deref().and_then(to16))
    }

    /// Each replacement from `genesis` to the identity this device holds, as
    /// `(from, to)`; `None` where one of them is not here yet.
    ///
    /// A device paired after a replacement, and a vault restored from the code, hold an
    /// identity they never took. Whoever let them in stood behind it.
    fn steps_to_own_identity(
        &self,
        conn: &Connection,
        genesis: &Id,
    ) -> rusqlite::Result<Option<Vec<(Id, Id)>>> {
        let held = self.keychain.identity_id();
        let steps = way(
            held,
            |id| *id,
            |at| {
                if at == genesis {
                    Ok::<_, rusqlite::Error>(None)
                } else {
                    replaced_by(conn, at)
                }
            },
        )?;
        Ok((steps.last() == Some(genesis)).then(|| {
            steps
                .windows(2)
                .rev()
                .map(|step| (step[1], step[0]))
                .collect()
        }))
    }

    /// Bring everything that hangs on the account's identity in step with the chain,
    /// where it was `before`.
    ///
    /// The roster of each replacement that is on the chain now and was not is applied in
    /// order. One that this device does not follow is stored and its roster not applied,
    /// so the devices it certified are recorded when the person chooses it.
    pub(super) fn follow_the_chain(
        &self,
        tx: &Transaction<'_>,
        before: &[Known],
    ) -> rusqlite::Result<()> {
        let had: BTreeSet<Id> = before.iter().map(|(id, _)| *id).collect();
        self.recompute_identity_head(tx)?;
        let chain = self.chain_identities(tx)?;
        // Every replacement of an identity that was not known before can be judged now.
        for (id, id_s_pub) in chain.iter().filter(|(id, _)| !had.contains(id)) {
            Self::purge_unverifiable_siblings(tx, id, id_s_pub)?;
        }
        for (at, (id, _)) in chain.iter().enumerate().skip(1) {
            if !had.contains(id) {
                self.apply_roster_of(tx, &chain, at)?;
            }
        }
        // Which rows of the ledger are the account identity's depends on the head
        // (ADR-0058 §3), and whose rows count on the rosters.
        self.refold_device_revocations(tx)?;
        let left = |(id, _): &Known| !chain.iter().any(|(on, _)| on == id);
        if before.iter().any(left) {
            self.read_certs_again(tx, &chain, &had)?;
        }
        Ok(())
    }

    /// Apply the certificates in the log that an identity on `chain` issued which was not
    /// in `had`. They were refused while this device followed another replacement.
    fn read_certs_again(
        &self,
        tx: &Transaction<'_>,
        chain: &[Known],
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
            let Some(op) = self.open_logged_op(&signers, &envelope) else {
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

    /// Take back what an older build got wrong: there a certificate of a replaced identity
    /// that arrived late put its device back under that identity, so the device counts as
    /// cut off since #1643. Run once an open, after [`Self::recompute_identity_head`].
    ///
    /// It moves a row only where the list this device follows has the device, under the
    /// keys the row has. So a made-up device, and one that a later replacement left out,
    /// stay as they are. One that was removed without a replacement is on that list, and
    /// its removal is kept apart from the row and goes on counting.
    pub(crate) fn restore_the_members(&self, tx: &Transaction<'_>) -> rusqlite::Result<()> {
        let head = self.current_identity(tx)?.identity_id;
        let replaced: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM devices d
                            JOIN replaced_identities r ON r.identity_id = d.identity_id)",
            [],
            |r| r.get(0),
        )?;
        let payload: Option<Vec<u8>> = tx
            .prepare("SELECT payload FROM identity_transitions WHERE to_identity_id = ?1")?
            .query_row([&head[..]], |r| r.get(0))
            .optional()?
            .filter(|_| replaced);
        let Some(Ok(InnerOp::IdentityTransition(p))) = payload.map(|p| decode_inner_op(&p)) else {
            return Ok(());
        };
        let mut moved = 0;
        for entry in &p.roster {
            let Ok(cert) = DeviceCert::from_cbor(&entry.cert) else {
                continue;
            };
            let device = &cert.body.device_id;
            let held: Option<Vec<u8>> = tx
                .query_row(
                    "SELECT d.cert_blob FROM devices d
                     JOIN replaced_identities r ON r.identity_id = d.identity_id
                     WHERE d.device_id = ?1 AND d.d_d_pub IS ?2",
                    params![&device[..], &cert.body.d_d_pub[..]],
                    |r| r.get(0),
                )
                .optional()?;
            let same_key = held
                .and_then(|held| DeviceCert::from_cbor(&held).ok())
                .is_some_and(|held| held.body.d_s_pub == cert.body.d_s_pub);
            if same_key {
                moved += tx.execute(
                    "UPDATE devices SET cert_blob = ?2, identity_id = ?3 WHERE device_id = ?1",
                    params![&device[..], &entry.cert, &head[..]],
                )?;
            }
        }
        if moved > 0 {
            self.refold_device_revocations(tx)?;
        }
        Ok(())
    }

    /// [`Self::apply_roster`] with the roster of `chain[at]`.
    pub(super) fn apply_roster_of(
        &self,
        tx: &Transaction<'_>,
        chain: &[Known],
        at: usize,
    ) -> rusqlite::Result<()> {
        let to = &chain[at].0;
        let payload: Option<Vec<u8>> = tx
            .prepare("SELECT payload FROM identity_transitions WHERE to_identity_id = ?1")?
            .query_row([&to[..]], |r| r.get(0))
            .optional()?;
        if let Some(Ok(InnerOp::IdentityTransition(p))) = payload.map(|p| decode_inner_op(&p)) {
            let later: BTreeSet<Id> = chain[at + 1..].iter().map(|(id, _)| *id).collect();
            Self::apply_roster(tx, &p.roster, to, &later)?;
            note_first_heard(tx, self.clock.now_ms())?;
        }
        Ok(())
    }
}

/// Date each device that this one heard of only now.
pub(super) fn note_first_heard(tx: &Transaction<'_>, now_ms: u64) -> rusqlite::Result<()> {
    tx.execute(
        "UPDATE devices SET first_heard_ms = ?1 WHERE first_heard_ms IS NULL",
        [i64::try_from(now_ms).unwrap_or(i64::MAX)],
    )?;
    Ok(())
}

/// Whether a stored transition is sealed to whoever holds the recovery code.
pub(super) fn carries(payload: &[u8]) -> bool {
    matches!(
        decode_inner_op(payload),
        Ok(InnerOp::IdentityTransition(p)) if p.identity_share.is_some()
    )
}

/// The devices a stored transition names.
fn roster_of(payload: &[u8]) -> Vec<Id> {
    let Ok(InnerOp::IdentityTransition(p)) = decode_inner_op(payload) else {
        return Vec::new();
    };
    p.roster
        .iter()
        .filter_map(|e| DeviceCert::from_cbor(&e.cert).ok())
        .map(|cert| cert.body.device_id)
        .collect()
}

#[cfg(test)]
mod model;
