//! Groups: a commit of several entity ops, applied whole or not at all
//! (ADR-0065 §6, clarifications D8 and D13).
//!
//! # What makes an op a member
//!
//! A `Patch` names its group in its own `group` key, and every member a
//! command writes is one. A full-state op, which only an older build wrote,
//! has no key of its own to carry one, so such a member carries the top-level
//! mark
//! [`FULL_STATE_GROUP_KEY`] beside its entity's fields:
//! `{"id": bstr .size 16, "size": uint, "op": op-ref}`. `op` is the member's
//! own op-ref. A build from before this record reads the mark as an unknown
//! field of the entity, keeps it, and writes it back in its next full-state
//! op of that entity; the copy names the op it was copied from, not the op
//! carrying it, so it marks nothing. The fold never reads the mark as a
//! field, on any op.
//!
//! # Receiving one
//!
//! A member is stored in `ops` and counts toward the sync cursor like any
//! op that arrived, and its row in `pending_groups` holds it out of the fold:
//! it is pending, not parked, since it needs no upgrade, only the rest of its
//! group ([`Engine::fold_received`]). Once at least `size` members of
//! `(id, size)` are present, every held member is folded, in stamp order, in
//! the transaction that delivered the last one, and marked applied; a member
//! that arrives after that is folded at once (D8). The result is one function
//! of the set of ops present, whatever order they came in, and a projection
//! rebuild, which refolds in stamp order through this module, lands on it.
//!
//! A local group is folded in the transaction that appends it
//! ([`Engine::append_and_fold_group`]), its rows written as applied.
//!
//! `pending_groups.op_id` is the op's deterministic id
//! ([`remote_op_id`]), which is the `ops` row's id for every op this replica
//! received, so a member is one row however this replica learned of it: from
//! its op, from a snapshot that carried its version, or from both.
//!
//! [`FULL_STATE_GROUP_KEY`]: crate::inner_op::FULL_STATE_GROUP_KEY

use super::ids::blob16;
use super::lww::{materialize_member, materialize_remote, remap_legacy_inbox, LwwStamp};
use super::merge::OpRef;
use super::oplog::remote_op_id;
use super::{Engine, EngineError};
use crate::events::DomainEvent;
use crate::inner_op::{decode_inner_op, GroupWire, InnerOp, OpEffect, FULL_STATE_GROUP_KEY};
use crate::keychain::Keychain;
use ciborium::value::Value;
use rusqlite::{params, Transaction};
use std::borrow::Cow;
use std::collections::BTreeMap;
use sunrise_cbor::hlc::Hlc;
use sunrise_crypto::op_envelope::open_envelope;
use sunrise_crypto::{decode_envelope, OpEnvelope, StreamKey};
use sunrise_domain::Unknowns;
use sunrise_id::EntityRef;

/// One group: the commit's id and how many members it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Group {
    pub(super) id: [u8; 16],
    pub(super) size: u64,
}

impl Group {
    /// `(id, size)`, as a version records it.
    pub(super) const fn pair(self) -> ([u8; 16], u64) {
        (self.id, self.size)
    }
}

/// An entity a fold wrote, and how: what a caller reports as an event.
pub(super) type Folded = (EntityRef, OpEffect);

/// What a vault's logged ops are opened under again, when a held group
/// completes or the projection is rebuilt.
#[derive(Debug, Clone, Copy)]
pub(crate) enum LogKeys<'a> {
    /// This account's vault: its devices' signing keys and its own Stream
    /// keys.
    Account,
    /// A share's replica (ADR-0076 §3): the writers the share's reader
    /// believes and the keys held for the share, never the account's.
    Share(&'a ShareKeys),
}

/// The keys a share's replica opens its logged ops under: the owner's writers
/// as the share's reader believes them, and the key held for each epoch.
#[derive(Debug, Clone, Default)]
pub(crate) struct ShareKeys {
    /// Each writer's `D_s_pub`, by device.
    pub(crate) writers: BTreeMap<[u8; 16], [u8; 32]>,
    /// The share's key at each epoch held.
    pub(crate) keys: BTreeMap<u32, StreamKey>,
}

/// [`LogKeys`] resolved against one transaction: who signs, and what opens.
pub(super) struct Opener<'a> {
    signers: Cow<'a, BTreeMap<[u8; 16], [u8; 32]>>,
    keys: OpenKeys<'a>,
}

enum OpenKeys<'a> {
    Account(&'a Keychain),
    Share(&'a BTreeMap<u32, StreamKey>),
}

impl Opener<'_> {
    /// The inner op of the logged `env`, verified under its writer and opened
    /// under a key held at its epoch, or why not.
    pub(super) fn open(&self, env: &OpEnvelope) -> Result<Vec<u8>, &'static str> {
        let signer = self
            .signers
            .get(&env.device_id)
            .ok_or("has no known signer")?;
        let opened = match self.keys {
            OpenKeys::Account(keychain) => keychain
                .stream_keys_at(&env.stream_id, env.epoch)
                .iter()
                .map(Some)
                .chain([None])
                .find_map(|k| open_envelope(env, signer, k).ok()),
            OpenKeys::Share(keys) => keys
                .get(&env.epoch)
                .and_then(|k| open_envelope(env, signer, Some(k)).ok()),
        };
        opened.ok_or("does not open")
    }
}

/// The event a client is told for one folded entity op.
pub(super) const fn event_of(target: EntityRef, effect: OpEffect) -> DomainEvent {
    match effect {
        OpEffect::Create => DomainEvent::Created(target),
        OpEffect::Delete => DomainEvent::Deleted(target),
        OpEffect::Update | OpEffect::Control => DomainEvent::Updated(target),
    }
}

/// The group the op at `at` is a member of, or `None` for an op that is not
/// one. A group smaller than two, or a full-state mark that is malformed or
/// names another op, marks nothing.
pub(super) fn group_of(inner: &InnerOp, at: OpRef) -> Option<Group> {
    match inner {
        InnerOp::Patch(p) => p.group.as_ref().filter(|g| g.size >= 2).map(|g| Group {
            id: g.id,
            size: g.size,
        }),
        other => read_mark(
            other
                .full_state_unknowns()?
                .get(FULL_STATE_GROUP_KEY)?
                .get(),
            at,
        ),
    }
}

/// A full-state op's group mark, when it names `at`.
fn read_mark(v: &Value, at: OpRef) -> Option<Group> {
    let entries = v.as_map()?;
    let get = |name: &str| {
        entries
            .iter()
            .find(|(k, _)| k.as_text() == Some(name))
            .map(|(_, v)| v)
    };
    let id = get("id")?.as_bytes()?;
    let size = u64::try_from(get("size")?.as_integer()?).ok()?;
    let op = OpRef::from_value(get("op")?)?;
    (id.len() == 16 && size >= 2 && op == at).then(|| Group {
        id: blob16(id),
        size,
    })
}

/// Name `group` in `inner`, a `Patch` about to be sealed as its member.
pub(super) fn mark(inner: &mut InnerOp, group: Group) {
    if let InnerOp::Patch(p) = inner {
        p.group = Some(GroupWire {
            id: group.id,
            size: group.size,
            unknown: Unknowns::new(),
        });
    }
}

/// [`mark`] for a full-state op at `at`, as a build before `core.field_ops`
/// marked one. Test only: no command writes a full-state op.
#[cfg(test)]
pub(super) fn mark_full_state(inner: &mut InnerOp, group: Group, at: OpRef) {
    if let Some(unknown) = inner.full_state_unknowns_mut() {
        // Deterministic order: `id`, `op`, `size`.
        let mark = Value::Map(vec![
            (Value::Text("id".into()), Value::Bytes(group.id.to_vec())),
            (Value::Text("op".into()), at.to_value()),
            (
                Value::Text("size".into()),
                Value::Integer(group.size.into()),
            ),
        ]);
        unknown.insert(
            FULL_STATE_GROUP_KEY.to_owned(),
            sunrise_domain::CborValue(mark),
        );
    }
}

/// Record that the member at `at`, stamped `hlc`, of `group` is present;
/// `applied` when it has been folded.
fn record(
    tx: &Transaction<'_>,
    group: Group,
    at: OpRef,
    hlc: Hlc,
    applied: bool,
    received_at_ms: u64,
) -> rusqlite::Result<()> {
    tx.prepare(
        "INSERT OR IGNORE INTO pending_groups
         (group_id, group_size, op_id, hlc_ms, hlc_logical, device, seq, stream, applied,
          received_at_ms)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )?
    .execute(params![
        &group.id[..],
        group.size,
        &remote_op_id(&at.stream, &at.device, at.seq)[..],
        hlc.physical_ms,
        hlc.logical,
        &at.device[..],
        at.seq,
        &at.stream[..],
        i64::from(applied),
        received_at_ms,
    ])?;
    Ok(())
}

/// Record a member whose version a joined `doc_state` carried: it was
/// folded where the state was dumped. When was it received is the `ops`
/// row's, if this replica logged the op (a projection rebuild's base), and
/// the op's own clock reading otherwise.
pub(super) fn record_joined(
    tx: &Transaction<'_>,
    group: ([u8; 16], u64),
    at: OpRef,
    hlc: Hlc,
) -> rusqlite::Result<()> {
    use rusqlite::OptionalExtension;
    let (id, size) = group;
    let logged: Option<i64> = tx
        .query_row(
            "SELECT received_at FROM ops WHERE stream_id = ? AND device_id = ? AND seq = ?",
            params![&at.stream[..], &at.device[..], at.seq],
            |r| r.get(0),
        )
        .optional()?;
    let received_at_ms = logged.map_or(hlc.physical_ms, |ms| u64::try_from(ms).unwrap_or(0));
    record(tx, Group { id, size }, at, hlc, true, received_at_ms)
}

/// One held member, as `pending_groups` names it.
struct Held {
    at: OpRef,
}

impl Engine {
    /// `keys` resolved against `conn`: for the account, its devices' signing
    /// keys as `conn` holds them.
    pub(super) fn opener<'a>(
        &'a self,
        conn: &rusqlite::Connection,
        keys: LogKeys<'a>,
    ) -> Result<Opener<'a>, EngineError> {
        Ok(match keys {
            LogKeys::Account => Opener {
                signers: Cow::Owned(self.device_signing_keys(conn)?),
                keys: OpenKeys::Account(&self.keychain),
            },
            LogKeys::Share(share) => Opener {
                signers: Cow::Borrowed(&share.writers),
                keys: OpenKeys::Share(&share.keys),
            },
        })
    }

    /// Fold one received or replayed entity op: at once, or, for a member of
    /// a group not yet complete, not until it is. See the [module
    /// docs](self). A completed group's members are opened again under
    /// `keys`.
    ///
    /// Returns every entity the call folded, which is none for a member held
    /// back, and the whole group for the member that completes it.
    pub(super) fn fold_received(
        &self,
        tx: &Transaction<'_>,
        keys: LogKeys<'_>,
        inner: &InnerOp,
        lww: &LwwStamp,
        stream: &[u8; 16],
        received_at_ms: u64,
    ) -> Result<Vec<Folded>, EngineError> {
        let at = OpRef {
            stream: *stream,
            device: lww.device,
            seq: lww.seq,
        };
        let Some(group) = group_of(inner, at) else {
            materialize_remote(tx, inner, lww, stream)?;
            return Ok(vec![(inner.target_ref(), inner.effect())]);
        };
        record(tx, group, at, lww.hlc, false, received_at_ms)?;
        self.try_complete(tx, keys, group)
    }

    /// Fold every held member of `group` once at least its `size` members are
    /// present, in stamp order, and mark them applied.
    fn try_complete(
        &self,
        tx: &Transaction<'_>,
        keys: LogKeys<'_>,
        group: Group,
    ) -> Result<Vec<Folded>, EngineError> {
        let present: i64 = tx.query_row(
            "SELECT COUNT(*) FROM pending_groups WHERE group_id = ? AND group_size = ?",
            params![&group.id[..], group.size],
            |r| r.get(0),
        )?;
        if u64::try_from(present).unwrap_or(0) < group.size {
            return Ok(Vec::new());
        }
        let held: Vec<Held> = {
            let mut stmt = tx.prepare(
                "SELECT stream, device, seq FROM pending_groups
                 WHERE group_id = ? AND group_size = ? AND applied = 0
                 ORDER BY hlc_ms, hlc_logical, device, seq, stream",
            )?;
            let rows = stmt.query_map(params![&group.id[..], group.size], |r| {
                Ok(Held {
                    at: OpRef {
                        stream: blob16(&r.get::<_, Vec<u8>>(0)?),
                        device: blob16(&r.get::<_, Vec<u8>>(1)?),
                        seq: u64::try_from(r.get::<_, i64>(2)?).unwrap_or(0),
                    },
                })
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        if held.is_empty() {
            return Ok(Vec::new());
        }
        let opener = self.opener(tx, keys)?;
        let mut folded = Vec::with_capacity(held.len());
        for member in held {
            let (inner, lww) = open_logged(tx, &opener, member.at)?;
            materialize_member(tx, &inner, &lww, &member.at.stream, Some(group.pair()))?;
            tx.execute(
                "UPDATE pending_groups SET applied = 1
                 WHERE group_id = ? AND group_size = ? AND op_id = ?",
                params![
                    &group.id[..],
                    group.size,
                    &remote_op_id(&member.at.stream, &member.at.device, member.at.seq)[..]
                ],
            )?;
            folded.push((inner.target_ref(), inner.effect()));
        }
        Ok(folded)
    }

    /// Fold every group whose members are all present and some of them
    /// still held: after a snapshot join, which can bring the members a
    /// compacted log no longer carries.
    pub(super) fn complete_ready_groups(
        &self,
        tx: &Transaction<'_>,
        keys: LogKeys<'_>,
    ) -> Result<Vec<Folded>, EngineError> {
        let ready: Vec<Group> = {
            let mut stmt = tx.prepare(
                "SELECT group_id, group_size FROM pending_groups
                 GROUP BY group_id, group_size
                 HAVING COUNT(*) >= group_size AND MIN(applied) = 0
                 ORDER BY group_id, group_size",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(Group {
                    id: blob16(&r.get::<_, Vec<u8>>(0)?),
                    size: u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0),
                })
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let mut folded = Vec::new();
        for group in ready {
            folded.extend(self.try_complete(tx, keys, group)?);
        }
        Ok(folded)
    }
}

/// The op this replica logged at `at`, opened under `opener` and decoded,
/// with the stamp its envelope carries.
fn open_logged(
    tx: &Transaction<'_>,
    opener: &Opener<'_>,
    at: OpRef,
) -> Result<(InnerOp, LwwStamp), EngineError> {
    let damaged =
        |why: &str| EngineError::Invalid(format!("a held group member at seq {} {why}", at.seq));
    let bytes: Vec<u8> = tx.query_row(
        "SELECT envelope FROM ops WHERE stream_id = ? AND device_id = ? AND seq = ?",
        params![&at.stream[..], &at.device[..], at.seq],
        |r| r.get(0),
    )?;
    let env = decode_envelope(&bytes).map_err(|_| damaged("does not decode"))?;
    let inner_cbor = opener.open(&env).map_err(damaged)?;
    let mut inner = decode_inner_op(&inner_cbor).map_err(|_| damaged("does not decode"))?;
    remap_legacy_inbox(&mut inner);
    Ok((
        inner,
        LwwStamp {
            hlc: env.hlc,
            device: env.device_id,
            seq: env.seq,
        },
    ))
}

/// Record a local member, folded in the transaction that appends it.
pub(super) fn record_local(
    tx: &Transaction<'_>,
    group: Group,
    at: OpRef,
    hlc: Hlc,
    now_ms: u64,
) -> rusqlite::Result<()> {
    record(tx, group, at, hlc, true, now_ms)
}
