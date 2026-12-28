//! A recipient's replica of each shared Stream it reads (ADR-0076 §3 and §4,
//! migration 0057).
//!
//! [`Core::apply_shared_envelope`] is [`Core::read_shared_envelope`] with the
//! reader kept in the vault and what it reads applied. The reader's trust
//! roots, the granter's `ID_S_pub` the link carried, the owner's identities
//! and the writer certs it believes, live in `shared_stream_readers`,
//! `shared_stream_identities` and `shared_stream_writers`, keyed by the share
//! as `held_share_keys` is. An envelope that waits on a cert or a key is kept
//! in `shared_stream_pending` and read again when one lands, within a cap
//! per share and across every share, and for thirty days at most
//! ([`SHARED_WAITING_PER_SHARE_CAP`], [`SHARED_WAITING_TOTAL_CAP`],
//! [`SHARED_WAITING_TTL_MS`]).
//!
//! What a share reads is applied in a vault file of its own,
//! `shared/<granter_identity_id>-<stream_id>.db` beside `vault.db`, keyed by
//! the vault root and migrated to the account's schema
//! (`Engine::apply_shared_op`). Nothing in it is a row of the account's: an
//! owner that names one of this account's own Stream, entity or device ids
//! writes into the replica alone. Nothing writes to it but this path, and
//! nothing in it is published or pushed. A gap in it is caught up from the
//! owner's pinned snapshot (`snapshot`), and its attachments' bytes are kept
//! in a blob store of the share's own beside it (`blobs`).
//!
//! A share stops being read when it expires on this account's clock or when
//! the relay ends reading through its grant
//! ([`Core::record_shared_grant_revoked`]); what was applied stays until the
//! share is removed ([`Core::drop_held_share`]).

mod blobs;
mod erasure;
mod snapshot;

use super::shared_read::OpenedOp;
use super::{Core, CoreError, SharedRead, SharedStreamReader};
use crate::bytes::{hex_bytes, hex_short, to16};
use crate::engine::{newer_schema, EngineError, LogKeys, ReplicaApply, ShareKeys};
use crate::keychain::{held_shares, HeldShare, KeychainError};
use crate::queries::{Query, QueryResult};
use rusqlite::{params, OptionalExtension};
use std::collections::HashMap;
use sunrise_domain::Task;
use sunrise_id::{EntityKind, EntityRef};
use sunrise_storage::Db;
use sunrise_wire_protocol::{CursorEntry, SubscribeEntry};

/// A share's key: the identity it was accepted from and the owner's Stream.
type ShareKey = ([u8; 16], [u8; 16]);

/// The replicas a [`Core`] has open, by share.
pub(super) type Replicas = HashMap<ShareKey, Db>;

/// An envelope kept waiting: its writer, its `seq` and its bytes.
type Waiting = ([u8; 16], i64, Vec<u8>);

/// What reading an envelope of a share, and every waiting one it released,
/// left in the replica.
#[derive(Debug, Default)]
pub(super) struct Landed {
    /// Ops newly logged.
    applied: u32,
    /// Envelopes only a newer build reads, verbatim: not logged, so the
    /// replica's cursor stays below each (ADR-0083 §3).
    unread: Vec<Vec<u8>>,
}

impl Landed {
    /// Count what applying `envelope` in the replica did.
    fn note(&mut self, did: &ReplicaApply, envelope: &[u8]) {
        match did {
            ReplicaApply::Applied(_) => self.applied += 1,
            ReplicaApply::Duplicate => {}
            ReplicaApply::Skipped => self.unread.push(envelope.to_vec()),
        }
    }

    /// Count `envelope`, which was refused: a newer schema's may be refused
    /// only because this build misjudges what it holds, and one that does not
    /// decode may be in a format this build does not know.
    fn note_refused(&mut self, envelope: &[u8]) {
        if sunrise_crypto::decode_envelope(envelope).map_or(true, |env| newer_schema(&env)) {
            self.unread.push(envelope.to_vec());
        }
    }
}

/// What applying one envelope of a shared Stream did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedApplied {
    /// What the envelope read as.
    pub read: SharedRead,
    /// Ops newly logged in the replica, writer certs and grant copies among
    /// them: this envelope's, and every waiting one it released.
    pub applied: u32,
    /// Envelopes of the share still waiting on a cert or a key.
    pub waiting: u32,
}

/// A held share as a sync session subscribes to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SharedSubscription {
    /// The identity the share was accepted from: whose share a frame on
    /// `entry.stream_id` is applied as.
    pub(crate) granter_identity_id: [u8; 16],
    /// The `Subscribe` entry, naming its relay grant.
    pub(crate) entry: SubscribeEntry,
}

/// A Stream another account shared with this one, as this account holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptedStream {
    /// The identity the share was accepted from.
    pub granter_identity_id: [u8; 16],
    /// The owner's Stream id.
    pub stream_id: [u8; 16],
    /// The Stream's name, as the owner sealed it at the newest epoch held.
    pub name: String,
    /// The Stream's color, in its wire spelling.
    pub color: String,
    /// The newest epoch held.
    pub epoch: u32,
    /// When the share ends; `None` for never.
    pub expires_at_ms: Option<u64>,
    /// Every relay viewer grant the account claimed for the share.
    pub relay_grant_ids: Vec<[u8; 16]>,
    /// Whether the granter's key was kept at accept, which reading needs. A
    /// share accepted before migration 0057 was not, and reads once its link
    /// is accepted again.
    pub readable: bool,
    /// When the relay ended reading through the share's grant, if it did.
    pub grant_revoked_at_ms: Option<u64>,
    /// Ops logged in the replica, writer certs and grant copies among them.
    pub ops_applied: u64,
    /// Envelopes waiting on a cert or a key.
    pub waiting: u32,
}

impl Core {
    /// Read one envelope of the owner's Stream `stream_id`, shared by
    /// `granter_identity_id`, as [`Self::read_shared_envelope`] does, under
    /// the reader this account keeps for the share, and apply what it reads
    /// in the share's replica (ADR-0076 §3).
    ///
    /// An envelope that waits ([`SharedRead::Pending`]) is kept and read
    /// again whenever a later one believes a cert or holds an epoch; each it
    /// then reads is applied, and one it then refuses is dropped. What waits
    /// is bounded: past a cap per share or across every share the oldest is
    /// dropped, and one kept longer than thirty days is swept. Nothing is
    /// read once the share has expired ([`SharedRead::Expired`]) or the relay
    /// ended its grant ([`SharedRead::GrantRevoked`]).
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; [`EngineError::Invalid`] where no
    /// share of the Stream is held from that granter, or the share was held
    /// before its granter's key was kept (accept its link again); as
    /// [`Self::read_shared_envelope`] for an envelope it refuses, which
    /// changes nothing; storage failures, of the vault or the replica.
    pub fn apply_shared_envelope(
        &self,
        granter_identity_id: [u8; 16],
        stream_id: [u8; 16],
        envelope: &[u8],
    ) -> Result<SharedApplied, CoreError> {
        self.ensure_open()?;
        let now_ms = self.now_ms();
        let key = (granter_identity_id, stream_id);
        let db = self.db.lock();
        let held = held_share(&db, key)?;
        let (mut reader, revoked) = load_reader(&db, key)?.ok_or_else(unreadable)?;
        sweep_waiting(&db, now_ms)?;
        if revoked.is_some() {
            return Ok(SharedApplied {
                read: SharedRead::GrantRevoked,
                applied: 0,
                waiting: waiting(&db, key)?,
            });
        }
        let mut replicas = self.shared_replicas.lock();
        let replica = self.share_replica(&db, &mut replicas, key)?;
        let (read, landed) =
            self.apply_held_envelope(&db, replica, key, &mut reader, &held, envelope, now_ms)?;
        Ok(SharedApplied {
            read,
            applied: landed.applied,
            waiting: waiting(&db, key)?,
        })
    }

    /// Read `envelope` of the share `key` under `reader` and apply what it
    /// reads in `replica`: an envelope that waits is kept, and a cert or an
    /// epoch that lands releases what waited on it. Returns what it read and
    /// what that left in the replica.
    #[allow(
        clippy::too_many_arguments,
        reason = "the vault, the replica and the share's reader are each held by the caller's locks"
    )]
    pub(super) fn apply_held_envelope(
        &self,
        db: &Db,
        replica: &mut Db,
        key: ShareKey,
        reader: &mut SharedStreamReader,
        held: &HeldShare,
        envelope: &[u8],
        now_ms: u64,
    ) -> Result<(SharedRead, Landed), CoreError> {
        let (read, opened) = self.read_held(db, reader, held, envelope, now_ms)?;
        let mut landed = Landed::default();
        match &read {
            SharedRead::Pending(_) => keep_waiting(db, key, envelope, now_ms)?,
            SharedRead::Op { .. } | SharedRead::OtherRecipient => {
                let did = self.apply_opened(db, replica, reader, opened, envelope, now_ms)?;
                landed.note(&did, envelope);
            }
            SharedRead::WriterCert { .. } | SharedRead::EpochHeld { .. } => {
                let did = self.apply_opened(db, replica, reader, opened, envelope, now_ms)?;
                landed.note(&did, envelope);
                save_reader(db, key, reader)?;
                self.release_waiting(db, replica, key, reader, held, now_ms, &mut landed)?;
            }
            SharedRead::Expired | SharedRead::GrantRevoked => {}
        }
        Ok((read, landed))
    }

    /// Every Stream another account shared with this one and this account
    /// still holds, ordered by granter and then Stream: what a screen lists
    /// beside the account's own Streams.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; storage failures.
    pub fn accepted_streams(&self) -> Result<Vec<AcceptedStream>, CoreError> {
        self.ensure_open()?;
        let db = self.db.lock();
        let mut out = Vec::new();
        for held in held_shares(&db)? {
            let key = (held.granter_identity_id, held.stream_id);
            let reader = load_reader(&db, key)?;
            let ops_applied = if reader.is_some() && self.replica_path(key).exists() {
                let mut replicas = self.shared_replicas.lock();
                let replica = self.share_replica(&db, &mut replicas, key)?;
                replica_op_count(replica)?
            } else {
                0
            };
            out.push(AcceptedStream {
                granter_identity_id: held.granter_identity_id,
                stream_id: held.stream_id,
                name: held.name,
                color: held.color,
                epoch: held.epoch,
                expires_at_ms: held.expires_at_ms,
                relay_grant_ids: held.relay_grant_ids,
                readable: reader.is_some(),
                grant_revoked_at_ms: reader.and_then(|(_, at)| at),
                ops_applied,
                waiting: waiting(&db, key)?,
            });
        }
        Ok(out)
    }

    /// The Tasks of the owner's Stream `stream_id` its share's replica holds,
    /// as [`Query::StreamTasks`] answers for one of this account's own.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; [`EngineError::Invalid`] where no
    /// share of the Stream is held from that granter; storage failures.
    pub fn shared_stream_tasks(
        &self,
        granter_identity_id: [u8; 16],
        stream_id: [u8; 16],
    ) -> Result<Vec<Task>, CoreError> {
        self.ensure_open()?;
        let key = (granter_identity_id, stream_id);
        let db = self.db.lock();
        held_share(&db, key)?;
        if !self.replica_path(key).exists() {
            return Ok(Vec::new());
        }
        let mut replicas = self.shared_replicas.lock();
        let replica = self.share_replica(&db, &mut replicas, key)?;
        let stream = EntityRef::new(EntityKind::Stream, stream_id);
        match self.engine.query(replica, Query::StreamTasks(stream))? {
            QueryResult::StreamTasks(tasks) => Ok(tasks),
            other => Err(EngineError::Invalid(format!("unexpected answer {other:?}")).into()),
        }
    }

    /// The tasks edited in the replica of the share `key` by an op that
    /// reached this device after `after_ms`, each with when the last did. Only
    /// an op written since the share was accepted counts, and not one on a task
    /// first heard of since then: an owner's create is logged as the same
    /// `task.patch` an edit is, so a new task is told by its first op.
    pub(super) fn shared_edits(
        &self,
        key: ShareKey,
        after_ms: u64,
    ) -> Result<HashMap<[u8; 16], u64>, CoreError> {
        self.ensure_open()?;
        let db = self.db.lock();
        if !self.replica_path(key).exists() {
            return Ok(HashMap::new());
        }
        let accepted_ms: i64 = db.conn().query_row(
            "SELECT COALESCE(MIN(accepted_at_ms), 0) FROM held_share_keys
             WHERE granter_identity_id = ? AND stream_id = ?",
            params![&key.0[..], &key.1[..]],
            |r| r.get(0),
        )?;
        let mut replicas = self.shared_replicas.lock();
        let replica = self.share_replica(&db, &mut replicas, key)?;
        let mut stmt = replica.conn().prepare(
            "SELECT target_id, MAX(received_at) FROM ops
             WHERE stream_id = ?1 AND target_kind = 'task'
               AND received_at > ?2 AND ts_ms > ?3
               AND target_id NOT IN (
                   SELECT target_id FROM ops
                   WHERE stream_id = ?1 AND target_kind = 'task'
                   GROUP BY target_id
                   HAVING MIN(received_at) > ?2 AND MIN(ts_ms) > ?3)
             GROUP BY target_id",
        )?;
        let rows = stmt
            .query_map(
                params![
                    &key.1[..],
                    i64::try_from(after_ms).unwrap_or(i64::MAX),
                    accepted_ms
                ],
                |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, i64>(1)?)),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, at)| Some((to16(&id)?, u64::try_from(at).ok()?)))
            .collect())
    }

    /// Record that the relay refused or ended reading the owner's
    /// `stream_id` through the share's relay grant with
    /// `RELAY_GRANT_REVOKED`: nothing more of the share is read, and what was
    /// applied stays (ADR-0076 §4). Accepting its link again reads it again.
    /// Returns whether a reader of the share was held.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; storage failures.
    pub fn record_shared_grant_revoked(
        &self,
        granter_identity_id: [u8; 16],
        stream_id: [u8; 16],
    ) -> Result<bool, CoreError> {
        self.ensure_open()?;
        let now_ms = self.now_ms();
        let db = self.db.lock();
        let changed = db.conn().execute(
            "UPDATE shared_stream_readers SET grant_revoked_at_ms = ?
             WHERE granter_identity_id = ? AND stream_id = ?
               AND grant_revoked_at_ms IS NULL",
            params![
                i64::try_from(now_ms).unwrap_or(i64::MAX),
                &granter_identity_id[..],
                &stream_id[..]
            ],
        )?;
        Ok(changed > 0)
    }

    /// Every held share a sync session reads through its relay grant, each as
    /// the `Subscribe` entry that names it: the owner's Stream, the relay
    /// grant claimed at the newest epoch held, and the replica's own cursors
    /// for the Stream, which gate nothing of the account's (ADR-0074).
    ///
    /// A share is left out where nothing it delivered could be read: its
    /// granter's key was not kept (accepted before migration 0057), the relay
    /// ended its grant ([`Self::record_shared_grant_revoked`]), or it expired
    /// on this account's clock. Ordered by granter and then Stream.
    ///
    /// # Errors
    /// [`CoreError::Closed`] after close; storage failures.
    pub(crate) fn sync_shared_subscriptions(&self) -> Result<Vec<SharedSubscription>, CoreError> {
        self.ensure_open()?;
        let now_ms = self.now_ms();
        let db = self.db.lock();
        let mut out = Vec::new();
        for held in held_shares(&db)? {
            let key = (held.granter_identity_id, held.stream_id);
            if held.expires_at_ms.is_some_and(|at| now_ms >= at) {
                continue;
            }
            match load_reader(&db, key)? {
                Some((_, None)) => {}
                Some((_, Some(_))) | None => continue,
            }
            let Some(grant) = newest_relay_grant(&db, key)? else {
                continue;
            };
            let cursors = if self.replica_path(key).exists() {
                let mut replicas = self.shared_replicas.lock();
                replica_cursors(self.share_replica(&db, &mut replicas, key)?, &key.1)?
            } else {
                Vec::new()
            };
            out.push(SharedSubscription {
                granter_identity_id: key.0,
                entry: SubscribeEntry {
                    grant: Some(grant),
                    cursors,
                    stream_id: key.1,
                },
            });
        }
        Ok(out)
    }

    /// Keep the granter's `ID_S_pub` for the share of `stream_id` it signed,
    /// as a share is accepted, and read it again if the relay had ended its
    /// grant: the accept claimed one.
    pub(super) fn keep_share_reader(
        db: &Db,
        granter_id_s_pub: &[u8; 32],
        stream_id: &[u8; 16],
    ) -> rusqlite::Result<()> {
        let granter = sunrise_crypto::identity_id_from_pub(granter_id_s_pub);
        db.conn().execute(
            "INSERT INTO shared_stream_readers
                 (granter_identity_id, stream_id, granter_id_s_pub, grant_revoked_at_ms)
             VALUES (?, ?, ?, NULL)
             ON CONFLICT (granter_identity_id, stream_id) DO UPDATE SET
                 granter_id_s_pub = excluded.granter_id_s_pub,
                 grant_revoked_at_ms = NULL",
            params![&granter[..], &stream_id[..], &granter_id_s_pub[..]],
        )?;
        Ok(())
    }

    /// Forget everything read of the share of `stream_id` from
    /// `granter_identity_id`: its reader, what it believes and waits on, its
    /// replica file with every copy of it, and its blob store.
    pub(super) fn forget_share_replica(
        &self,
        db: &Db,
        granter_identity_id: [u8; 16],
        stream_id: [u8; 16],
    ) -> Result<(), CoreError> {
        let key = (granter_identity_id, stream_id);
        for table in [
            "shared_stream_readers",
            "shared_stream_identities",
            "shared_stream_writers",
            "shared_stream_pending",
        ] {
            db.conn().execute(
                &format!("DELETE FROM {table} WHERE granter_identity_id = ? AND stream_id = ?"),
                params![&key.0[..], &key.1[..]],
            )?;
        }
        self.shared_replicas.lock().remove(&key);
        let blobs = Db::remove_dir(&self.shared_blob_dir(key));
        let path = self.replica_path(key);
        // A rebuild or a migration left a copy of the replica beside it,
        // which holds the owner's data as the replica did.
        let copies = Db::backups(&path)
            .iter()
            .try_for_each(|copy| Db::remove_files(&copy.path));
        if let Err(e) = Db::remove_files(&path).and(copies).and(blobs) {
            tracing::warn!(
                ev = "core.share.replica_remove_failed",
                cause = %e,
                "a removed share's replica file could not be deleted"
            );
        }
        Ok(())
    }

    /// Where the replica of the share `key` lives.
    fn replica_path(&self, key: ShareKey) -> std::path::PathBuf {
        self.vault_dir().join("shared").join(format!(
            "{}-{}.db",
            hex_bytes(&key.0),
            hex_bytes(&key.1)
        ))
    }

    /// The replica of the share `key`, opened on first use, and rebuilt under
    /// the share's own keys when a build whose fold differs opens it.
    ///
    /// A replica whose log does not rebuild under them is dropped and
    /// started again empty: its cursors go with it, so the next `Subscribe`
    /// reads the Stream again from the relay, and the owner's pinned
    /// snapshot covers what the relay no longer holds.
    fn share_replica<'a>(
        &self,
        db: &Db,
        replicas: &'a mut Replicas,
        key: ShareKey,
    ) -> Result<&'a mut Db, CoreError> {
        if let std::collections::hash_map::Entry::Vacant(slot) = replicas.entry(key) {
            // A snapshot holds no replica, and opening one would write
            // beside the live vault.
            self.ensure_writable()?;
            let path = self.replica_path(key);
            Db::create_parent_dir(&path)
                .map_err(|e| EngineError::Invalid(format!("the shared replica's folder: {e}")))?;
            let keychain = self.engine.keychain();
            let mut replica = keychain.open_share_replica(&path)?;
            let keys = self.share_keys(db, key, None)?;
            if let Err(e) = self
                .engine
                .rebuild_if_stale_with(&mut replica, LogKeys::Share(&keys))
            {
                tracing::warn!(
                    ev = "core.share.replica_rebuild_failed",
                    stream_h = hex_short(&key.1),
                    cause = %e,
                    "a shared Stream's replica did not rebuild under its keys; it is read again from the relay"
                );
                drop(replica);
                Db::remove_files(&path)
                    .map_err(|e| EngineError::Invalid(format!("the shared replica's file: {e}")))?;
                replica = keychain.open_share_replica(&path)?;
                self.engine
                    .rebuild_if_stale_with(&mut replica, LogKeys::Share(&keys))?;
            }
            slot.insert(replica);
        }
        Ok(replicas
            .get_mut(&key)
            .unwrap_or_else(|| unreachable!("inserted above")))
    }

    /// What the replica of the share `key` opens its logged ops under: the
    /// writers `reader` believes, or the vault keeps for the share where no
    /// reader is at hand, and every key held for the share.
    fn share_keys(
        &self,
        db: &Db,
        key: ShareKey,
        reader: Option<&SharedStreamReader>,
    ) -> Result<ShareKeys, CoreError> {
        let writers = match reader {
            Some(reader) => reader.writers().map(|(d, pk)| (*d, *pk)).collect(),
            None => pairs(db, "shared_stream_writers", "device_id, d_s_pub", key)?
                .into_iter()
                .collect(),
        };
        let keys = self.engine.keychain().held_share_keys(db, &key.0, &key.1)?;
        Ok(ShareKeys { writers, keys })
    }

    /// Apply `opened`, read from `envelope` by `reader`, in `replica`. An op
    /// that verified and did not open to one this build knows is skipped.
    fn apply_opened(
        &self,
        db: &Db,
        replica: &mut Db,
        reader: &SharedStreamReader,
        opened: Option<OpenedOp>,
        envelope: &[u8],
        now_ms: u64,
    ) -> Result<ReplicaApply, CoreError> {
        let Some(OpenedOp { env, inner }) = opened else {
            return Ok(ReplicaApply::Skipped);
        };
        let key = (reader.granter_identity_id(), env.stream_id);
        let keys = self.share_keys(db, key, Some(reader))?;
        Ok(self
            .engine
            .apply_shared_op(replica, &keys, &env, envelope, inner, now_ms)?)
    }

    /// Read every envelope the share `key` keeps waiting again, until a pass
    /// releases none, applying each that reads and dropping each refused.
    /// Counts what they left in the replica in `landed`.
    #[allow(
        clippy::too_many_arguments,
        reason = "as `apply_held_envelope`, and what it counts into"
    )]
    fn release_waiting(
        &self,
        db: &Db,
        replica: &mut Db,
        key: ShareKey,
        reader: &mut SharedStreamReader,
        held: &HeldShare,
        now_ms: u64,
        landed: &mut Landed,
    ) -> Result<(), CoreError> {
        loop {
            let mut released = false;
            for (device_id, seq, envelope) in waiting_envelopes(db, key)? {
                // A refusal is the envelope's, whether reading it or applying
                // what it read refused it, so both drop it the same way: one
                // left waiting would fail every later landing that re-reads it.
                let outcome = match self.read_held(db, reader, held, &envelope, now_ms) {
                    Ok((SharedRead::Pending(_), _)) => continue,
                    Ok((SharedRead::Expired, _)) => return Ok(()),
                    Ok((read, opened)) => {
                        if matches!(
                            read,
                            SharedRead::WriterCert { .. } | SharedRead::EpochHeld { .. }
                        ) {
                            save_reader(db, key, reader)?;
                        }
                        self.apply_opened(db, replica, reader, opened, &envelope, now_ms)
                    }
                    Err(e) => Err(e),
                };
                match outcome {
                    Ok(did) => landed.note(&did, &envelope),
                    Err(e) if is_refusal(&e) => {
                        landed.note_refused(&envelope);
                        tracing::warn!(
                            ev = "core.share.waiting_refused",
                            cause = %e,
                            "a waiting envelope of a shared Stream was refused and dropped"
                        );
                    }
                    Err(e) => return Err(e),
                }
                stop_waiting(db, key, &device_id, seq, &envelope)?;
                released = true;
            }
            if !released {
                return Ok(());
            }
        }
    }
}

/// An error that refuses the envelope rather than failing to store it.
fn is_refusal(e: &CoreError) -> bool {
    matches!(
        e,
        CoreError::Engine(EngineError::RemoteOpInvalid(_))
            | CoreError::Keychain(KeychainError::ShareGrant(_))
    )
}

fn unreadable() -> CoreError {
    CoreError::Engine(EngineError::Invalid(
        "the share was accepted before its granter's key was kept; accept its link again to read it"
            .into(),
    ))
}

/// The share `key`, as `held_share_keys` holds it.
fn held_share(db: &Db, key: ShareKey) -> Result<HeldShare, CoreError> {
    held_shares(db)?
        .into_iter()
        .find(|h| (h.granter_identity_id, h.stream_id) == key)
        .ok_or_else(|| {
            CoreError::Engine(EngineError::Invalid(
                "no share of the Stream is held from that granter".into(),
            ))
        })
}

/// The relay grant the share `key` was claimed under at its newest epoch: the
/// one a rotation's re-sealed link claimed last, and so the one the owner's
/// relay holds in force for the Stream.
fn newest_relay_grant(db: &Db, key: ShareKey) -> rusqlite::Result<Option<[u8; 16]>> {
    let grant: Option<Vec<u8>> = db
        .conn()
        .query_row(
            "SELECT relay_grant_id FROM held_share_keys
             WHERE granter_identity_id = ? AND stream_id = ?
             ORDER BY epoch DESC LIMIT 1",
            params![&key.0[..], &key.1[..]],
            |r| r.get(0),
        )
        .optional()?;
    Ok(grant.as_deref().and_then(to16))
}

/// The replica's cursors for `stream_id`: how far it holds each owner
/// device's ops without a hole, as the account's own `sync_cursors` say for
/// its streams.
fn replica_cursors(replica: &Db, stream_id: &[u8; 16]) -> rusqlite::Result<Vec<CursorEntry>> {
    let mut stmt = replica.conn().prepare(
        "SELECT device_id, last_applied_seq FROM sync_cursors
         WHERE stream_id = ? ORDER BY device_id",
    )?;
    let rows = stmt
        .query_map(params![&stream_id[..]], |r| {
            Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, i64>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(dev, seq)| {
            Some(CursorEntry {
                device_id: to16(&dev)?,
                last_applied_seq: u64::try_from(seq).unwrap_or(0),
            })
        })
        .collect())
}

/// The reader kept for the share `key`, and when the relay ended its grant.
fn load_reader(
    db: &Db,
    key: ShareKey,
) -> rusqlite::Result<Option<(SharedStreamReader, Option<u64>)>> {
    let row: Option<(Vec<u8>, Option<i64>)> = db
        .conn()
        .query_row(
            "SELECT granter_id_s_pub, grant_revoked_at_ms FROM shared_stream_readers
             WHERE granter_identity_id = ? AND stream_id = ?",
            params![&key.0[..], &key.1[..]],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((pk, revoked)) = row else {
        return Ok(None);
    };
    let Ok(granter_id_s_pub) = <[u8; 32]>::try_from(pk.as_slice()) else {
        return Ok(None);
    };
    let identities = pairs(db, "shared_stream_identities", "identity_id, id_s_pub", key)?;
    let writers = pairs(db, "shared_stream_writers", "device_id, d_s_pub", key)?;
    let reader = SharedStreamReader::restored(granter_id_s_pub, key.1, identities, writers);
    Ok(Some((
        reader,
        revoked.map(|at| u64::try_from(at).unwrap_or(0)),
    )))
}

/// The `(id, key)` rows of `table` for the share `key`, skipping any whose
/// widths are wrong.
fn pairs(
    db: &Db,
    table: &str,
    columns: &str,
    key: ShareKey,
) -> rusqlite::Result<Vec<([u8; 16], [u8; 32])>> {
    let mut stmt = db.conn().prepare(&format!(
        "SELECT {columns} FROM {table} WHERE granter_identity_id = ? AND stream_id = ?"
    ))?;
    let rows = stmt
        .query_map(params![&key.0[..], &key.1[..]], |r| {
            Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, pk)| Some((to16(&id)?, <[u8; 32]>::try_from(pk.as_slice()).ok()?)))
        .collect())
}

/// Keep every identity and writer `reader` believes for the share `key`.
fn save_reader(db: &Db, key: ShareKey, reader: &SharedStreamReader) -> rusqlite::Result<()> {
    for (id, pk) in reader.identities() {
        db.conn().execute(
            "INSERT OR IGNORE INTO shared_stream_identities
                 (granter_identity_id, stream_id, identity_id, id_s_pub)
             VALUES (?, ?, ?, ?)",
            params![&key.0[..], &key.1[..], &id[..], &pk[..]],
        )?;
    }
    for (device, pk) in reader.writers() {
        db.conn().execute(
            "INSERT OR IGNORE INTO shared_stream_writers
                 (granter_identity_id, stream_id, device_id, d_s_pub)
             VALUES (?, ?, ?, ?)",
            params![&key.0[..], &key.1[..], &device[..], &pk[..]],
        )?;
    }
    Ok(())
}

/// How many envelopes one share may keep waiting.
///
/// A waiting envelope has verified nothing: its writer's cert or its epoch's
/// key is what is missing, so its device, `seq`, epoch and bytes are whatever
/// the relay sent. Without a ceiling the relay could fill the vault, and every
/// envelope kept is read again on each cert or epoch landing of its share.
///
/// The honest population is larger than `deferred_ops`' burst: a Stream's
/// history at the shared epoch, delivered before its writer's cert, waits
/// whole until the cert lands, and an envelope at an epoch from before the
/// share never reads at all. 4096 covers a Stream with that much history at
/// one epoch. Overflow evicts the oldest, for `DEFERRED_TOTAL_CAP`'s reasons
/// in `engine::deferred`: junk is pushed out again by ordinary traffic.
pub(crate) const SHARED_WAITING_PER_SHARE_CAP: i64 = 4096;

/// How many envelopes every share together may keep waiting: four full
/// shares, so a recipient of several busy Streams is bounded too.
pub(crate) const SHARED_WAITING_TOTAL_CAP: i64 = 16_384;

/// How long a waiting envelope is kept, on this account's clock, before it is
/// swept away: thirty days, as `DEFERRED_TTL_MS` in `engine::deferred`. One that
/// waits this long waits on a cert or a key that is not coming, most often
/// an epoch from before the share or one after its recipient was revoked.
pub(crate) const SHARED_WAITING_TTL_MS: u64 = 30 * 24 * 60 * 60 * 1000;

/// Keep `envelope`, which waits, to read again, within the caps above. Read
/// already as waiting, so it decodes.
///
/// A row is keyed by the envelope's bytes as well as the device and `seq` it
/// claims (migration 0059), since neither has verified: an envelope claiming
/// a writer's device and `seq` is kept beside, never instead of, another
/// claiming the same ones, and the one that verifies applies once a cert or
/// key lands. The same bytes delivered again are one row.
fn keep_waiting(db: &Db, key: ShareKey, envelope: &[u8], now_ms: u64) -> Result<(), CoreError> {
    let env = sunrise_crypto::decode_envelope(envelope)
        .map_err(|e| EngineError::RemoteOpInvalid(format!("decode: {e}")))?;
    let tx = db.conn().unchecked_transaction()?;
    tx.execute(
        "INSERT OR IGNORE INTO shared_stream_pending
             (granter_identity_id, stream_id, device_id, seq, envelope, received_at_ms)
         VALUES (?, ?, ?, ?, ?, ?)",
        params![
            &key.0[..],
            &key.1[..],
            &env.device_id[..],
            i64::try_from(env.seq).unwrap_or(i64::MAX),
            envelope,
            i64::try_from(now_ms).unwrap_or(i64::MAX)
        ],
    )?;
    // `received_at_ms` does not order rows within one millisecond, so the
    // rest of the key breaks the tie and keeps the eviction total.
    let mut evicted = tx.execute(
        "DELETE FROM shared_stream_pending
         WHERE (granter_identity_id, stream_id, device_id, seq, envelope) IN (
             SELECT granter_identity_id, stream_id, device_id, seq, envelope
             FROM shared_stream_pending
             WHERE granter_identity_id = ?1 AND stream_id = ?2
             ORDER BY received_at_ms DESC, device_id DESC, seq DESC, envelope DESC
             LIMIT -1 OFFSET ?3
         )",
        params![&key.0[..], &key.1[..], SHARED_WAITING_PER_SHARE_CAP],
    )?;
    evicted += tx.execute(
        "DELETE FROM shared_stream_pending
         WHERE (granter_identity_id, stream_id, device_id, seq, envelope) IN (
             SELECT granter_identity_id, stream_id, device_id, seq, envelope
             FROM shared_stream_pending
             ORDER BY received_at_ms DESC, granter_identity_id DESC, stream_id DESC,
                      device_id DESC, seq DESC, envelope DESC
             LIMIT -1 OFFSET ?1
         )",
        params![SHARED_WAITING_TOTAL_CAP],
    )?;
    tx.commit()?;
    if evicted > 0 {
        tracing::warn!(
            ev = "core.share.waiting_evicted",
            n_dropped = evicted,
            stream_h = hex_short(&key.1),
            "the shared Streams' waiting envelopes are full; the oldest were dropped"
        );
    }
    Ok(())
}

/// Drop every waiting envelope, of any share, kept longer than
/// [`SHARED_WAITING_TTL_MS`].
fn sweep_waiting(db: &Db, now_ms: u64) -> rusqlite::Result<()> {
    let cutoff = i64::try_from(now_ms.saturating_sub(SHARED_WAITING_TTL_MS)).unwrap_or(i64::MAX);
    db.conn().execute(
        "DELETE FROM shared_stream_pending WHERE received_at_ms < ?",
        params![cutoff],
    )?;
    Ok(())
}

/// The envelopes the share `key` keeps waiting, in the order their writers
/// claim to have written them, and those claiming the same device and `seq`
/// by their bytes.
fn waiting_envelopes(db: &Db, key: ShareKey) -> rusqlite::Result<Vec<Waiting>> {
    let mut stmt = db.conn().prepare(
        "SELECT device_id, seq, envelope FROM shared_stream_pending
         WHERE granter_identity_id = ? AND stream_id = ?
         ORDER BY device_id, seq, envelope",
    )?;
    let rows = stmt
        .query_map(params![&key.0[..], &key.1[..]], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Vec<u8>>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(d, seq, e)| Some((to16(&d)?, seq, e)))
        .collect())
}

/// Drop the one waiting row of `envelope`, leaving any other envelope that
/// claims the same device and `seq` to be read on its own.
fn stop_waiting(
    db: &Db,
    key: ShareKey,
    device_id: &[u8; 16],
    seq: i64,
    envelope: &[u8],
) -> rusqlite::Result<()> {
    db.conn().execute(
        "DELETE FROM shared_stream_pending
         WHERE granter_identity_id = ? AND stream_id = ? AND device_id = ? AND seq = ?
           AND envelope = ?",
        params![&key.0[..], &key.1[..], &device_id[..], seq, envelope],
    )?;
    Ok(())
}

fn waiting(db: &Db, key: ShareKey) -> rusqlite::Result<u32> {
    let n: i64 = db.conn().query_row(
        "SELECT COUNT(*) FROM shared_stream_pending
         WHERE granter_identity_id = ? AND stream_id = ?",
        params![&key.0[..], &key.1[..]],
        |r| r.get(0),
    )?;
    Ok(u32::try_from(n).unwrap_or(u32::MAX))
}

fn replica_op_count(replica: &Db) -> rusqlite::Result<u64> {
    let n: i64 = replica
        .conn()
        .query_row("SELECT COUNT(*) FROM ops", [], |r| r.get(0))?;
    Ok(u64::try_from(n).unwrap_or(0))
}
