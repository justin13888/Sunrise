//! A recipient applies the owner's shared Stream in a replica of its own,
//! keeping what it believes in the vault (ADR-0076 §3 and §4).

use super::*;
use crate::core::{SharedPending, SharedRead};
use sunrise_domain::{StreamDraft, TaskDraft};

mod erasure;
mod fork;

const T: u64 = 1_700_000_000_000;

async fn account(dir: &std::path::Path) -> Core {
    Core::open(cfg(dir), unlock()).await.unwrap()
}

async fn account_at(dir: &std::path::Path, clock: &Arc<FakeClock>) -> Core {
    let config = CoreConfig::with_clock(
        dir.to_path_buf(),
        "0.1.0+test",
        Arc::clone(clock) as Arc<dyn crate::config::Clock>,
        seeded_rng(),
    );
    Core::open(config, unlock()).await.unwrap()
}

async fn stream(core: &Core, name: &str) -> sunrise_id::EntityRef {
    core.submit(Command::CreateStream(StreamDraft {
        name: name.into(),
        ..Default::default()
    }))
    .await
    .unwrap()
    .entity
}

async fn task(core: &Core, s: sunrise_id::EntityRef, title: &str) {
    core.submit(Command::CreateTask(TaskDraft {
        title: title.into(),
        stream_id: Some(s),
        ..Default::default()
    }))
    .await
    .unwrap();
}

/// The owner's envelopes in `s`, in its log's order.
fn envelopes(owner: &Core, s: sunrise_id::EntityRef) -> Vec<Vec<u8>> {
    let db = owner.db.lock();
    let mut stmt = db
        .conn()
        .prepare("SELECT envelope FROM ops WHERE stream_id = ? ORDER BY seq")
        .unwrap();
    stmt.query_map(rusqlite::params![&s.bytes()[..]], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn share_and_accept(
    owner: &Core,
    s: sunrise_id::EntityRef,
    recipient: &Core,
    expires_at_ms: Option<u64>,
) {
    let grant = owner
        .share_stream(
            s,
            &recipient.identity_signing_pub(),
            recipient.identity_dh_pub(),
            expires_at_ms,
        )
        .unwrap();
    recipient
        .accept_share(&owner.identity_signing_pub(), &grant, [0x5a; 16])
        .unwrap();
}

/// Applies every envelope in `envs` as the share of `s` from `owner`,
/// returning the ops applied.
fn apply_all(recipient: &Core, owner: &Core, s: sunrise_id::EntityRef, envs: &[Vec<u8>]) -> u32 {
    envs.iter()
        .map(|e| {
            recipient
                .apply_shared_envelope(owner.identity_id(), *s.bytes(), e)
                .unwrap()
                .applied
        })
        .sum()
}

fn titles(recipient: &Core, owner: &Core, s: sunrise_id::EntityRef) -> Vec<String> {
    let mut t: Vec<String> = recipient
        .shared_stream_tasks(owner.identity_id(), *s.bytes())
        .unwrap()
        .into_iter()
        .map(|t| t.title)
        .collect();
    t.sort();
    t
}

fn rows(core: &Core, table: &str) -> i64 {
    let db = core.db.lock();
    db.conn()
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

/// The first op waits for its writer's cert, the cert releases it, and both
/// Tasks render from the replica. Nothing lands in the recipient's own op
/// log, tasks or outbox.
#[tokio::test]
async fn a_recipient_applies_the_owners_tasks_in_a_replica_of_its_own() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (owner, recipient) = (account(da.path()).await, account(db.path()).await);
    let s = stream(&owner, "Garden").await;
    task(&owner, s, "before the share").await;
    share_and_accept(&owner, s, &recipient, None);
    task(&owner, s, "after the share").await;
    let own = stream(&recipient, "Mine").await;
    task(&recipient, own, "my own").await;
    let (ops, tasks, outbox) = (
        rows(&recipient, "ops"),
        rows(&recipient, "tasks"),
        rows(&recipient, "outbox"),
    );

    let envs = envelopes(&owner, s);
    let first = recipient
        .apply_shared_envelope(owner.identity_id(), *s.bytes(), &envs[0])
        .unwrap();
    assert_eq!(
        first.read,
        SharedRead::Pending(SharedPending::UnknownWriter {
            device_id: owner.engine.keychain().device_id()
        })
    );
    assert_eq!((first.applied, first.waiting), (0, 1));
    assert_eq!(
        apply_all(&recipient, &owner, s, &envs[1..]),
        3,
        "the cert, then both tasks"
    );
    assert_eq!(
        titles(&recipient, &owner, s),
        vec!["after the share", "before the share"]
    );
    // The cert is logged too, so the replica's cursor runs over the owner's
    // whole chain in the Stream with no hole where it stood.
    let cursor: i64 = recipient.shared_replicas.lock()[&(owner.identity_id(), *s.bytes())]
        .conn()
        .query_row(
            "SELECT last_applied_seq FROM sync_cursors WHERE stream_id = ?",
            rusqlite::params![&s.bytes()[..]],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(cursor, i64::try_from(envs.len()).unwrap());
    assert_eq!(
        apply_all(&recipient, &owner, s, &envs),
        0,
        "applied again, nothing is new"
    );

    assert_eq!(rows(&recipient, "ops"), ops);
    assert_eq!(rows(&recipient, "tasks"), tasks);
    assert_eq!(rows(&recipient, "outbox"), outbox);
    let accepted = recipient.accepted_streams().unwrap();
    assert_eq!(accepted.len(), 1);
    assert_eq!(accepted[0].name, "Garden");
    assert!(accepted[0].readable);
    assert_eq!(accepted[0].waiting, 0);
    assert_eq!(accepted[0].ops_applied, 3, "two tasks and the cert");
    assert_eq!(accepted[0].grant_revoked_at_ms, None);
}

/// What the owner does to a shared task after the share was accepted is news
/// once it arrives, once per watermark; the stream's history before it, and a
/// task the owner just made, are not.
#[tokio::test]
async fn an_owners_edit_after_the_share_is_a_change_to_tell() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let clock = Arc::new(FakeClock(PLMutex::new(T)));
    let owner = account_at(da.path(), &clock).await;
    let recipient = account_at(db.path(), &clock).await;
    let s = stream(&owner, "Garden").await;
    let water = owner
        .submit(Command::CreateTask(TaskDraft {
            title: "Water".into(),
            stream_id: Some(s),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    let rename = |title: &str| Command::UpdateTask {
        id: water,
        patch: sunrise_domain::TaskPatch {
            title: Some(title.into()),
            ..Default::default()
        },
    };
    owner.submit(rename("Water the beds")).await.unwrap();
    *clock.0.lock() += 1_000;
    share_and_accept(&owner, s, &recipient, None);
    apply_all(&recipient, &owner, s, &envelopes(&owner, s));
    assert_eq!(recipient.shared_changes(0).unwrap(), [], "history");

    *clock.0.lock() += 1_000;
    owner.submit(rename("Water the roses")).await.unwrap();
    task(&owner, s, "Weed").await;
    apply_all(&recipient, &owner, s, &envelopes(&owner, s));
    let changed = recipient.shared_changes(0).unwrap();
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert_eq!(changed[0].task, water);
    assert_eq!(changed[0].stream, "Garden");
    assert_eq!(changed[0].title, "Water the roses");
    assert!(!changed[0].done);
    let seen = changed[0].received_ms;
    assert_eq!(recipient.shared_changes(seen).unwrap(), []);

    *clock.0.lock() += 1_000;
    owner.submit(Command::CompleteTask(water)).await.unwrap();
    apply_all(&recipient, &owner, s, &envelopes(&owner, s));
    let done = recipient.shared_changes(seen).unwrap();
    assert_eq!(done.len(), 1);
    assert!(done[0].done);
}

/// `envelope` with one byte of its signature flipped: it decodes as the
/// original does, and verifies under nobody's key.
fn forged(envelope: &[u8]) -> Vec<u8> {
    let sig = sunrise_crypto::decode_envelope(envelope).unwrap().sig;
    let at = envelope
        .windows(sig.len())
        .position(|w| w == sig)
        .expect("the signature is in the bytes");
    let mut out = envelope.to_vec();
    out[at] ^= 0x01;
    out
}

/// An envelope kept waiting on its writer's cert that is refused once the
/// cert lands, here a forgery, is dropped: the landing succeeds, nothing of
/// the forgery reaches the replica, and the real envelope still applies.
#[tokio::test]
async fn a_waiting_envelope_refused_when_read_again_is_dropped() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (owner, recipient) = (account(da.path()).await, account(db.path()).await);
    let s = stream(&owner, "Garden").await;
    task(&owner, s, "real").await;
    share_and_accept(&owner, s, &recipient, None);
    let envs = envelopes(&owner, s);

    let first = recipient
        .apply_shared_envelope(owner.identity_id(), *s.bytes(), &forged(&envs[0]))
        .unwrap();
    assert!(matches!(
        first.read,
        SharedRead::Pending(SharedPending::UnknownWriter { .. })
    ));
    assert_eq!(rows(&recipient, "shared_stream_pending"), 1);

    let cert = recipient
        .apply_shared_envelope(owner.identity_id(), *s.bytes(), &envs[1])
        .unwrap();
    assert!(matches!(cert.read, SharedRead::WriterCert { .. }));
    assert_eq!((cert.applied, cert.waiting), (1, 0), "the cert alone");
    assert_eq!(rows(&recipient, "shared_stream_pending"), 0);
    assert!(titles(&recipient, &owner, s).is_empty());
    assert_eq!(recipient.accepted_streams().unwrap()[0].ops_applied, 1);

    assert_eq!(apply_all(&recipient, &owner, s, &envs[..1]), 1);
    assert_eq!(titles(&recipient, &owner, s), vec!["real"]);
}

/// `envelope` with one byte of its signature moved by `step`, wrapping: it
/// decodes as the original does, verifies under nobody's key, and sorts
/// below the original for -1 and above it for +1, at the first byte that
/// does not wrap.
fn forged_by(envelope: &[u8], step: i8) -> Vec<u8> {
    let sig = sunrise_crypto::decode_envelope(envelope).unwrap().sig;
    let start = envelope
        .windows(sig.len())
        .position(|w| w == sig)
        .expect("the signature is in the bytes");
    let at = (start..start + sig.len())
        .find(|&i| envelope[i].checked_add_signed(step).is_some())
        .expect("a signature byte that moves without wrapping");
    let mut out = envelope.to_vec();
    out[at] = out[at].wrapping_add_signed(step);
    out
}

/// A forged envelope that claims a writer's device and `seq` and arrives
/// first does not shadow the real one for them (#1346): every one waits, and
/// once the cert lands each forgery is refused and the real op applies,
/// whether a forgery is read again before the real envelope or after it.
#[tokio::test]
async fn a_forged_waiting_envelope_does_not_shadow_the_real_one() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (owner, recipient) = (account(da.path()).await, account(db.path()).await);
    let s = stream(&owner, "Garden").await;
    task(&owner, s, "real").await;
    share_and_accept(&owner, s, &recipient, None);
    let envs = envelopes(&owner, s);
    let (below, above) = (forged_by(&envs[0], -1), forged_by(&envs[0], 1));
    assert!(below < envs[0] && envs[0] < above);

    for envelope in [below, above, envs[0].clone()] {
        let read = recipient
            .apply_shared_envelope(owner.identity_id(), *s.bytes(), &envelope)
            .unwrap();
        assert!(matches!(
            read.read,
            SharedRead::Pending(SharedPending::UnknownWriter { .. })
        ));
    }
    assert_eq!(
        rows(&recipient, "shared_stream_pending"),
        3,
        "both forgeries and the real envelope wait"
    );
    let again = recipient
        .apply_shared_envelope(owner.identity_id(), *s.bytes(), &envs[0])
        .unwrap();
    assert_eq!(again.waiting, 3, "the same bytes again are one row");

    let cert = recipient
        .apply_shared_envelope(owner.identity_id(), *s.bytes(), &envs[1])
        .unwrap();
    assert!(matches!(cert.read, SharedRead::WriterCert { .. }));
    assert_eq!(
        (cert.applied, cert.waiting),
        (2, 0),
        "the cert and the real op"
    );
    assert_eq!(titles(&recipient, &owner, s), vec!["real"]);
}

/// Keeps `n` junk rows waiting under the share `(granter, stream)`, received
/// at `at_ms`, with `seq` from 1.
fn junk_waiting(core: &Core, granter: [u8; 16], stream: [u8; 16], n: i64, at_ms: u64) {
    let db = core.db.lock();
    let tx = db.conn().unchecked_transaction().unwrap();
    for seq in 1..=n {
        tx.execute(
            "INSERT INTO shared_stream_pending
                 (granter_identity_id, stream_id, device_id, seq, envelope, received_at_ms)
             VALUES (?, ?, ?, ?, x'00', ?)",
            rusqlite::params![
                &granter[..],
                &stream[..],
                &[0xee_u8; 16][..],
                seq,
                i64::try_from(at_ms).unwrap()
            ],
        )
        .unwrap();
    }
    tx.commit().unwrap();
}

fn waiting_rows(core: &Core, granter: [u8; 16], stream: [u8; 16]) -> i64 {
    let db = core.db.lock();
    db.conn()
        .query_row(
            "SELECT COUNT(*) FROM shared_stream_pending
             WHERE granter_identity_id = ? AND stream_id = ?",
            rusqlite::params![&granter[..], &stream[..]],
            |r| r.get(0),
        )
        .unwrap()
}

/// Waiting envelopes are bounded per share and across every share: past
/// either cap the oldest are dropped and the one just kept stays.
#[tokio::test]
async fn waiting_envelopes_are_capped_oldest_first() {
    use crate::core::shared_replica::{SHARED_WAITING_PER_SHARE_CAP, SHARED_WAITING_TOTAL_CAP};
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let clock = Arc::new(FakeClock(PLMutex::new(T)));
    let owner = account(da.path()).await;
    let recipient = account_at(db.path(), &clock).await;
    let s = stream(&owner, "Garden").await;
    task(&owner, s, "waits").await;
    share_and_accept(&owner, s, &recipient, None);
    let envs = envelopes(&owner, s);
    let share = (owner.identity_id(), *s.bytes());

    junk_waiting(
        &recipient,
        share.0,
        share.1,
        SHARED_WAITING_PER_SHARE_CAP,
        T - 1,
    );
    let other = ([0x77; 16], [0x78; 16]);
    junk_waiting(
        &recipient,
        other.0,
        other.1,
        SHARED_WAITING_TOTAL_CAP - SHARED_WAITING_PER_SHARE_CAP,
        T - 2,
    );
    let kept = recipient
        .apply_shared_envelope(share.0, share.1, &envs[0])
        .unwrap();
    assert!(matches!(kept.read, SharedRead::Pending(_)));
    assert_eq!(
        waiting_rows(&recipient, share.0, share.1),
        SHARED_WAITING_PER_SHARE_CAP,
        "the share's oldest was dropped"
    );
    assert_eq!(
        rows(&recipient, "shared_stream_pending"),
        SHARED_WAITING_TOTAL_CAP
    );
    let newest_kept: i64 = recipient
        .db
        .lock()
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM shared_stream_pending WHERE received_at_ms = ?",
            rusqlite::params![i64::try_from(T).unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(newest_kept, 1, "the envelope just kept stays");

    // A third share's row overflows the total, and the next keep, here a
    // re-delivery, drops the oldest row of any share: the other share's.
    junk_waiting(&recipient, [0x79; 16], [0x7a; 16], 1, T);
    let kept = recipient
        .apply_shared_envelope(share.0, share.1, &envs[0])
        .unwrap();
    assert!(matches!(kept.read, SharedRead::Pending(_)));
    assert_eq!(
        rows(&recipient, "shared_stream_pending"),
        SHARED_WAITING_TOTAL_CAP
    );
    assert_eq!(
        waiting_rows(&recipient, other.0, other.1),
        SHARED_WAITING_TOTAL_CAP - SHARED_WAITING_PER_SHARE_CAP - 1
    );
}

/// A waiting envelope kept past the TTL is swept by the next delivery of any
/// share, and none younger is.
#[tokio::test]
async fn a_waiting_envelope_past_the_ttl_is_swept() {
    use crate::core::shared_replica::SHARED_WAITING_TTL_MS;
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let clock = Arc::new(FakeClock(PLMutex::new(T)));
    let owner = account(da.path()).await;
    let recipient = account_at(db.path(), &clock).await;
    let s = stream(&owner, "Garden").await;
    share_and_accept(&owner, s, &recipient, None);
    task(&owner, s, "one").await;
    let envs = envelopes(&owner, s);
    let other = ([0x77; 16], [0x78; 16]);
    junk_waiting(&recipient, other.0, other.1, 2, T);

    *clock.0.lock() = T + SHARED_WAITING_TTL_MS;
    assert_eq!(apply_all(&recipient, &owner, s, &envs[..1]), 1, "the cert");
    assert_eq!(
        rows(&recipient, "shared_stream_pending"),
        2,
        "not yet past it"
    );

    *clock.0.lock() = T + SHARED_WAITING_TTL_MS + 1;
    assert_eq!(apply_all(&recipient, &owner, s, &envs[1..]), 1, "the task");
    assert_eq!(rows(&recipient, "shared_stream_pending"), 0);
    assert_eq!(titles(&recipient, &owner, s), vec!["one"]);
}

/// What the reader believes outlives the vault's close: after a reopen, an
/// op of a writer already believed applies at once.
#[tokio::test]
async fn the_reader_is_kept_across_a_reopen() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let owner = account(da.path()).await;
    let s = stream(&owner, "Garden").await;
    let recipient = account(db.path()).await;
    share_and_accept(&owner, s, &recipient, None);
    task(&owner, s, "one").await;
    let envs = envelopes(&owner, s);
    assert_eq!(
        apply_all(&recipient, &owner, s, &envs),
        2,
        "the cert and the task"
    );
    recipient.close().await.unwrap();

    let recipient = account(db.path()).await;
    task(&owner, s, "two").await;
    let envs = envelopes(&owner, s);
    let last = recipient
        .apply_shared_envelope(owner.identity_id(), *s.bytes(), envs.last().unwrap())
        .unwrap();
    assert!(matches!(last.read, SharedRead::Op { .. }));
    assert_eq!(last.applied, 1);
    assert_eq!(titles(&recipient, &owner, s), vec!["one", "two"]);
}

/// Delivered last to first, every op waits until the cert and then the
/// rotation's grant copy land, and each one applies once they have.
#[tokio::test]
async fn waiting_ops_apply_once_the_cert_and_the_next_epoch_land() {
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let owner = account(dirs[0].path()).await;
    let ada = account(dirs[1].path()).await;
    let bob = account(dirs[2].path()).await;
    let s = stream(&owner, "Garden").await;
    task(&owner, s, "one").await;
    share_and_accept(&owner, s, &ada, None);
    share_and_accept(&owner, s, &bob, None);
    owner.revoke_share(s, bob.identity_id()).unwrap();
    task(&owner, s, "under the next epoch").await;

    let mut envs = envelopes(&owner, s);
    envs.reverse();
    assert_eq!(
        apply_all(&ada, &owner, s, &envs),
        5,
        "both tasks, two certs and a grant copy"
    );
    assert_eq!(titles(&ada, &owner, s), vec!["one", "under the next epoch"]);
    assert_eq!(ada.accepted_streams().unwrap()[0].waiting, 0);

    // The revoked one reads nothing under the next epoch, and keeps both
    // envelopes logged under it, the writer's cert and the task, waiting.
    apply_all(&bob, &owner, s, &envs);
    assert_eq!(titles(&bob, &owner, s), vec!["one"]);
    assert_eq!(bob.accepted_streams().unwrap()[0].waiting, 2);
}

/// Once the relay ends the share's grant nothing more is applied, what was
/// applied stays, and accepting the link again reads again.
#[tokio::test]
async fn a_revoked_grant_stops_reading_and_keeps_what_was_applied() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (owner, recipient) = (account(da.path()).await, account(db.path()).await);
    let s = stream(&owner, "Garden").await;
    let grant = owner
        .share_stream(
            s,
            &recipient.identity_signing_pub(),
            recipient.identity_dh_pub(),
            None,
        )
        .unwrap();
    recipient
        .accept_share(&owner.identity_signing_pub(), &grant, [0x5a; 16])
        .unwrap();
    task(&owner, s, "one").await;
    apply_all(&recipient, &owner, s, &envelopes(&owner, s));
    assert!(recipient
        .record_shared_grant_revoked(owner.identity_id(), *s.bytes())
        .unwrap());
    assert!(
        !recipient
            .record_shared_grant_revoked(owner.identity_id(), *s.bytes())
            .unwrap(),
        "recorded once"
    );

    task(&owner, s, "two").await;
    let envs = envelopes(&owner, s);
    let last = recipient
        .apply_shared_envelope(owner.identity_id(), *s.bytes(), envs.last().unwrap())
        .unwrap();
    assert_eq!(last.read, SharedRead::GrantRevoked);
    assert_eq!(last.applied, 0);
    assert_eq!(titles(&recipient, &owner, s), vec!["one"]);
    assert!(recipient.accepted_streams().unwrap()[0]
        .grant_revoked_at_ms
        .is_some());

    recipient
        .accept_share(&owner.identity_signing_pub(), &grant, [0x5b; 16])
        .unwrap();
    assert_eq!(apply_all(&recipient, &owner, s, &envs), 1);
    assert_eq!(titles(&recipient, &owner, s), vec!["one", "two"]);
}

/// Past the share's expiry nothing more is applied, and what was stays.
#[tokio::test]
async fn an_expired_share_applies_nothing_more() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let clock = Arc::new(FakeClock(PLMutex::new(T)));
    let owner = account(da.path()).await;
    let recipient = account_at(db.path(), &clock).await;
    let s = stream(&owner, "Garden").await;
    share_and_accept(&owner, s, &recipient, Some(T + 60_000));
    task(&owner, s, "one").await;
    assert_eq!(apply_all(&recipient, &owner, s, &envelopes(&owner, s)), 2);

    *clock.0.lock() = T + 60_000;
    task(&owner, s, "two").await;
    let envs = envelopes(&owner, s);
    let last = recipient
        .apply_shared_envelope(owner.identity_id(), *s.bytes(), envs.last().unwrap())
        .unwrap();
    assert_eq!(last.read, SharedRead::Expired);
    assert_eq!(titles(&recipient, &owner, s), vec!["one"]);
}

/// A sync session names a held share up to its expiry on this account's
/// clock and not from then on, so the relay never refuses a `Subscribe` for
/// it and the share is never recorded as revoked for having expired.
#[tokio::test]
async fn an_expired_share_is_left_out_of_the_sync_subscriptions() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let clock = Arc::new(FakeClock(PLMutex::new(T)));
    let owner = account(da.path()).await;
    let recipient = account_at(db.path(), &clock).await;
    let s = stream(&owner, "Garden").await;
    share_and_accept(&owner, s, &recipient, Some(T + 60_000));

    *clock.0.lock() = T + 59_999;
    let subs = recipient.sync_shared_subscriptions().unwrap();
    assert_eq!(subs.len(), 1, "named until its expiry");
    assert_eq!(subs[0].granter_identity_id, owner.identity_id());
    assert_eq!(subs[0].entry.stream_id, *s.bytes());
    assert_eq!(subs[0].entry.grant, Some([0x5a; 16]));

    *clock.0.lock() = T + 60_000;
    assert!(
        recipient.sync_shared_subscriptions().unwrap().is_empty(),
        "left out from its expiry on"
    );
    assert!(
        recipient.accepted_streams().unwrap()[0]
            .grant_revoked_at_ms
            .is_none(),
        "an expiry is not a revocation"
    );
}

/// A decline removes the share's reader and its replica file with its keys,
/// and the copy of the replica a rebuild took, which holds the owner's data
/// as the replica did.
#[tokio::test]
async fn dropping_a_share_removes_its_replica() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let owner = account(da.path()).await;
    let recipient = account(db.path()).await;
    let s = stream(&owner, "Garden").await;
    share_and_accept(&owner, s, &recipient, None);
    task(&owner, s, "one").await;
    apply_all(&recipient, &owner, s, &envelopes(&owner, s));
    // As a build with another fold left it, so the next open rebuilds it.
    on_replica(
        &recipient,
        &owner,
        s,
        "UPDATE projection_rebuild SET fold_v = 0;",
    );
    recipient.close().await.unwrap();
    let recipient = account(db.path()).await;
    assert_eq!(titles(&recipient, &owner, s), vec!["one"]);
    let copies = || {
        std::fs::read_dir(db.path().join("shared"))
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains(".bak")
            })
            .count()
    };
    assert!(copies() > 0, "the rebuild copied the replica first");
    let files = || {
        std::fs::read_dir(db.path().join("shared"))
            .map(Iterator::count)
            .unwrap_or(0)
    };
    assert!(files() > 0);

    assert!(recipient
        .drop_held_share(owner.identity_id(), *s.bytes())
        .unwrap());
    assert_eq!(files(), 0);
    assert!(recipient.accepted_streams().unwrap().is_empty());
    for table in [
        "shared_stream_readers",
        "shared_stream_identities",
        "shared_stream_writers",
        "shared_stream_pending",
    ] {
        assert_eq!(rows(&recipient, table), 0, "{table}");
    }
}

/// A share held with no reader kept, as one accepted before migration 0057
/// is, is listed as unreadable and refuses to apply anything.
#[tokio::test]
async fn a_share_with_no_reader_kept_is_not_read() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (owner, recipient) = (account(da.path()).await, account(db.path()).await);
    let s = stream(&owner, "Garden").await;
    share_and_accept(&owner, s, &recipient, None);
    recipient
        .db
        .lock()
        .conn()
        .execute("DELETE FROM shared_stream_readers", [])
        .unwrap();
    task(&owner, s, "one").await;

    assert!(!recipient.accepted_streams().unwrap()[0].readable);
    assert!(matches!(
        recipient.apply_shared_envelope(owner.identity_id(), *s.bytes(), &envelopes(&owner, s)[0]),
        Err(CoreError::Engine(EngineError::Invalid(_)))
    ));
    assert!(titles(&recipient, &owner, s).is_empty());
}

async fn task_ref(core: &Core, s: sunrise_id::EntityRef, title: &str) -> sunrise_id::EntityRef {
    core.submit(Command::CreateTask(TaskDraft {
        title: title.into(),
        stream_id: Some(s),
        ..Default::default()
    }))
    .await
    .unwrap()
    .entity
}

/// Completes `ids` in one commit: a group of one op per task.
async fn complete_all(core: &Core, ids: &[sunrise_id::EntityRef]) {
    core.submit(Command::BulkTasks(
        ids.iter()
            .map(|id| crate::BulkTaskItem {
                id: *id,
                action: crate::BulkTaskAction::Complete,
            })
            .collect(),
    ))
    .await
    .unwrap();
}

/// How many of the share's Tasks the replica shows done.
fn done(recipient: &Core, owner: &Core, s: sunrise_id::EntityRef) -> usize {
    recipient
        .shared_stream_tasks(owner.identity_id(), *s.bytes())
        .unwrap()
        .iter()
        .filter(|t| t.state == sunrise_domain::TaskState::Done)
        .count()
}

/// Runs `sql` on the replica of the share of `s` from `owner`.
fn on_replica(recipient: &Core, owner: &Core, s: sunrise_id::EntityRef, sql: &str) {
    recipient.shared_replicas.lock()[&(owner.identity_id(), *s.bytes())]
        .conn()
        .execute_batch(sql)
        .unwrap();
}

/// A group the owner committed shows in the replica whole or not at all: its
/// first member is held until the last arrives, and the last folds both,
/// opened under the share's keys (ADR-0065 §6).
#[tokio::test]
async fn a_group_shows_in_the_replica_only_once_it_is_whole() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (owner, recipient) = (account(da.path()).await, account(db.path()).await);
    let s = stream(&owner, "Garden").await;
    share_and_accept(&owner, s, &recipient, None);
    let a = task_ref(&owner, s, "a").await;
    let b = task_ref(&owner, s, "b").await;
    complete_all(&owner, &[a, b]).await;
    let envs = envelopes(&owner, s);
    let (head, last) = envs.split_at(envs.len() - 1);

    assert_eq!(
        apply_all(&recipient, &owner, s, head),
        4,
        "the cert, two tasks, one member"
    );
    assert_eq!(titles(&recipient, &owner, s), vec!["a", "b"]);
    assert_eq!(
        done(&recipient, &owner, s),
        0,
        "half a group shows nothing of it"
    );
    assert_eq!(apply_all(&recipient, &owner, s, last), 1);
    assert_eq!(
        done(&recipient, &owner, s),
        2,
        "the last member folds the whole group"
    );
    // Nothing of the account's own holds a group row for it.
    assert_eq!(rows(&recipient, "pending_groups"), 0);
}

/// A replica a build with another fold opens is rebuilt from its log under
/// the share's keys: what a cleared projection lost comes back, the group
/// with it, and the rebuild is recorded at this build's fold.
#[tokio::test]
async fn a_stale_replica_is_rebuilt_under_the_shares_keys() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let owner = account(da.path()).await;
    let recipient = account(db.path()).await;
    let s = stream(&owner, "Garden").await;
    share_and_accept(&owner, s, &recipient, None);
    let a = task_ref(&owner, s, "a").await;
    let b = task_ref(&owner, s, "b").await;
    complete_all(&owner, &[a, b]).await;
    apply_all(&recipient, &owner, s, &envelopes(&owner, s));
    assert_eq!(done(&recipient, &owner, s), 2);
    // As a build with another fold left it: no record of this fold, and a
    // projection the rebuild must re-derive.
    on_replica(
        &recipient,
        &owner,
        s,
        "UPDATE projection_rebuild SET fold_v = 0; DELETE FROM tasks;",
    );
    assert!(titles(&recipient, &owner, s).is_empty());
    recipient.close().await.unwrap();

    let recipient = account(db.path()).await;
    assert_eq!(titles(&recipient, &owner, s), vec!["a", "b"]);
    assert_eq!(done(&recipient, &owner, s), 2);
    let fold_v: i64 = recipient.shared_replicas.lock()[&(owner.identity_id(), *s.bytes())]
        .conn()
        .query_row("SELECT fold_v FROM projection_rebuild", [], |r| r.get(0))
        .unwrap();
    assert_eq!(fold_v, i64::from(crate::engine::FOLD_V));
}

/// A replica whose log no longer opens under what the share holds is dropped
/// and started again empty, cursors and all, so the next `Subscribe` reads
/// the Stream again rather than the open failing.
#[tokio::test]
async fn a_replica_that_does_not_rebuild_is_started_again() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let owner = account(da.path()).await;
    let recipient = account(db.path()).await;
    let s = stream(&owner, "Garden").await;
    share_and_accept(&owner, s, &recipient, None);
    task(&owner, s, "one").await;
    apply_all(&recipient, &owner, s, &envelopes(&owner, s));
    on_replica(
        &recipient,
        &owner,
        s,
        "UPDATE projection_rebuild SET fold_v = 0;",
    );
    recipient
        .db
        .lock()
        .conn()
        .execute("DELETE FROM shared_stream_writers", [])
        .unwrap();
    recipient.close().await.unwrap();

    let recipient = account(db.path()).await;
    assert!(titles(&recipient, &owner, s).is_empty());
    let accepted = recipient.accepted_streams().unwrap();
    assert_eq!(accepted[0].ops_applied, 0, "the replica holds nothing");
    let subs = recipient.sync_shared_subscriptions().unwrap();
    assert!(
        subs[0].entry.cursors.is_empty(),
        "so it is read from the start"
    );
}

/// The owner's snapshot record of `s`, written by compacting everything it
/// holds: what its relay pins for the Stream.
fn owner_record(owner: &Core, s: sunrise_id::EntityRef) -> Vec<u8> {
    owner.set_compaction_policy(crate::engine::CompactionPolicy {
        retention_ms: 0,
        known_device_window_ms: 1,
        snapshot_every_ms: 0,
        ..crate::engine::CompactionPolicy::default()
    });
    owner.compact_op_log().unwrap();
    owner
        .stream_snapshot(*s.bytes())
        .unwrap()
        .expect("compaction wrote a record of the Stream")
}

/// A replica that never read the owner's ops is caught up from the owner's
/// snapshot record alone: the writer cert it carries is believed, the
/// record verifies under it, its Tasks render, and the replica's cursor
/// rises to its frontier, so the ops below it are covered and the next one
/// applies on top. Nothing reaches the account's own vault.
#[tokio::test]
async fn a_replica_is_caught_up_from_the_owners_snapshot() {
    use crate::engine::SnapshotApplied;
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (owner, recipient) = (account(da.path()).await, account(db.path()).await);
    let s = stream(&owner, "Garden").await;
    task(&owner, s, "before the share").await;
    share_and_accept(&owner, s, &recipient, None);
    task(&owner, s, "after the share").await;
    let envs = envelopes(&owner, s);
    let record = owner_record(&owner, s);
    let (ops, tasks) = (rows(&recipient, "ops"), rows(&recipient, "tasks"));

    let applied = recipient
        .apply_shared_snapshot(owner.identity_id(), *s.bytes(), &record)
        .unwrap();
    assert!(
        matches!(applied, SnapshotApplied::Applied { .. }),
        "{applied:?}"
    );
    assert_eq!(
        titles(&recipient, &owner, s),
        vec!["after the share", "before the share"]
    );
    let subs = recipient.sync_shared_subscriptions().unwrap();
    assert_eq!(
        subs[0].entry.cursors[0].last_applied_seq,
        u64::try_from(envs.len()).unwrap(),
        "the cursor stands at the record's frontier"
    );
    assert_eq!(
        apply_all(&recipient, &owner, s, &envs),
        0,
        "every op below the frontier is covered"
    );
    assert_eq!(
        recipient
            .apply_shared_snapshot(owner.identity_id(), *s.bytes(), &record)
            .unwrap(),
        SnapshotApplied::Covered
    );
    task(&owner, s, "later").await;
    let later = envelopes(&owner, s);
    assert_eq!(
        apply_all(&recipient, &owner, s, &later[later.len() - 1..]),
        1
    );
    assert_eq!(titles(&recipient, &owner, s).len(), 3);
    assert_eq!(rows(&recipient, "ops"), ops);
    assert_eq!(rows(&recipient, "tasks"), tasks);
}

/// `core` signs its next op 2^20 places up, as after a restore that could not read what
/// it replaced.
fn leaps(core: &Core) {
    let sql = "INSERT INTO own_seq_floor (stream_id, seq)
               SELECT x'', MAX(seq) + 1048576 FROM ops WHERE true
               ON CONFLICT(stream_id) DO UPDATE SET seq = excluded.seq";
    core.db.lock().conn().execute(sql, []).unwrap();
}

/// `core` goes on past every gap, as after the wait.
fn passes_gaps(core: &Core) {
    core.set_compaction_policy(crate::CompactionPolicy {
        pass_gap_after_ms: 0,
        ..crate::CompactionPolicy::default()
    });
    core.compact_op_log().unwrap();
}

/// The owner skipped places of its own, and later goes on past them (ADR-0086 §9).
/// A replica that read the op above the gap takes the record that states a place
/// above it, and the ops after that.
#[tokio::test]
async fn a_replica_follows_its_owner_past_a_gap() {
    use crate::engine::SnapshotApplied;
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (owner, recipient) = (account(da.path()).await, account(db.path()).await);
    let s = stream(&owner, "Garden").await;
    share_and_accept(&owner, s, &recipient, None);
    task(&owner, s, "below the gap").await;
    let below = envelopes(&owner, s).len();
    leaps(&owner);
    task(&owner, s, "above the gap").await;
    apply_all(&recipient, &owner, s, &envelopes(&owner, s));
    assert!(owner.can_seal(*s.bytes()).unwrap().is_some());
    passes_gaps(&owner);
    let record = owner_record(&owner, s);
    let applied = recipient
        .apply_shared_snapshot(owner.identity_id(), *s.bytes(), &record)
        .unwrap();
    assert!(
        matches!(applied, SnapshotApplied::Applied { .. }),
        "{applied:?}"
    );
    let subs = recipient.sync_shared_subscriptions().unwrap();
    let at = subs[0].entry.cursors[0].last_applied_seq;
    assert!(at > u64::try_from(below).unwrap() + 1_000_000, "{at}");
    task(&owner, s, "later").await;
    apply_all(&recipient, &owner, s, &envelopes(&owner, s));
    assert_eq!(
        titles(&recipient, &owner, s),
        ["above the gap", "below the gap", "later"]
    );
}

/// A record is applied only as the share it names: one of another Stream is
/// refused, and one of a share the relay ended is not read.
#[tokio::test]
async fn a_snapshot_of_another_stream_or_an_ended_share_is_refused() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (owner, recipient) = (account(da.path()).await, account(db.path()).await);
    let s = stream(&owner, "Garden").await;
    let other = stream(&owner, "Shed").await;
    share_and_accept(&owner, s, &recipient, None);
    share_and_accept(&owner, other, &recipient, None);
    task(&owner, other, "in the shed").await;
    let shed = owner_record(&owner, other);

    assert!(matches!(
        recipient.apply_shared_snapshot(owner.identity_id(), *s.bytes(), &shed),
        Err(CoreError::Engine(EngineError::SnapshotRefused { .. }))
    ));
    assert!(titles(&recipient, &owner, s).is_empty());
    recipient
        .record_shared_grant_revoked(owner.identity_id(), *other.bytes())
        .unwrap();
    assert!(matches!(
        recipient.apply_shared_snapshot(owner.identity_id(), *other.bytes(), &shed),
        Err(CoreError::Engine(EngineError::Invalid(_)))
    ));
    assert!(titles(&recipient, &owner, other).is_empty());
}

/// An attachment of the owner's in a shared Stream is offered for fetch
/// through the share's grant, its bytes are checked to be the attachment's
/// before they are kept, and they are kept in the share's own blob store,
/// readable through the share and gone with it.
#[tokio::test]
async fn a_shared_attachments_bytes_are_fetched_through_the_grant_into_the_shares_store() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (owner, recipient) = (account(da.path()).await, account(db.path()).await);
    let s = stream(&owner, "Garden").await;
    share_and_accept(&owner, s, &recipient, None);
    let t = task_ref(&owner, s, "plant").await;
    let att = owner
        .attach_file(t, "bed.txt".into(), "text/plain".into(), b"tomatoes")
        .await
        .unwrap();
    apply_all(&recipient, &owner, s, &envelopes(&owner, s));

    let wanted = recipient.shared_blobs_awaiting_bytes(4).unwrap();
    assert_eq!(wanted.len(), 1);
    assert_eq!(wanted[0].share, (owner.identity_id(), *s.bytes()));
    assert_eq!(
        wanted[0].grant, [0x5a; 16],
        "the grant the share was claimed under"
    );
    assert_eq!(wanted[0].blob.blob_id, att.blob_id);
    assert_eq!(
        recipient
            .shared_attachment_bytes(owner.identity_id(), *s.bytes(), att.id)
            .unwrap(),
        None,
        "nothing is here before the fetch"
    );

    let mut relay = crate::test_support::BlobRelay::holding(&owner, &wanted[0].blob);
    let body = relay.blobs.clone();
    for chunks in relay.blobs.values_mut() {
        *chunks[0].last_mut().unwrap() ^= 1;
    }
    crate::blob_sync::down_pass(&recipient, &mut relay)
        .await
        .unwrap();
    assert_eq!(
        recipient
            .shared_attachment_bytes(owner.identity_id(), *s.bytes(), att.id)
            .unwrap(),
        None,
        "a forged chunk is not kept"
    );
    recipient.transfers().retry_clear(&att.blob_id);
    relay.blobs = body;
    crate::blob_sync::down_pass(&recipient, &mut relay)
        .await
        .unwrap();
    assert_eq!(
        recipient
            .shared_attachment_bytes(owner.identity_id(), *s.bytes(), att.id)
            .unwrap()
            .as_deref(),
        Some(&b"tomatoes"[..])
    );
    assert!(recipient.shared_blobs_awaiting_bytes(4).unwrap().is_empty());
    assert!(
        !sunrise_storage::BlobStore::new(db.path())
            .unwrap()
            .has_all(&att.blob_id, att.chunk_count)
            .unwrap(),
        "nothing was written in the account's own blob store"
    );

    recipient
        .drop_held_share(owner.identity_id(), *s.bytes())
        .unwrap();
    assert_eq!(
        std::fs::read_dir(db.path().join("shared"))
            .map(Iterator::count)
            .unwrap_or(0),
        0,
        "the share's blob store goes with it"
    );
}

/// `from`'s own envelopes in its log's order, each with its Stream and kind.
fn own_ops(from: &Core) -> Vec<([u8; 16], String, Vec<u8>)> {
    let me = from.engine.keychain().device_id();
    let db = from.db.lock();
    let mut stmt = db
        .conn()
        .prepare("SELECT stream_id, inner_kind, envelope FROM ops WHERE device_id = ? ORDER BY seq")
        .unwrap();
    stmt.query_map(rusqlite::params![&me[..]], |r| {
        let stream: Vec<u8> = r.get(0)?;
        Ok((stream.try_into().unwrap(), r.get(1)?, r.get(2)?))
    })
    .unwrap()
    .collect::<rusqlite::Result<_>>()
    .unwrap()
}

/// `from`'s own envelopes in `s`, in its log's order.
fn own_in(from: &Core, s: sunrise_id::EntityRef) -> Vec<Vec<u8>> {
    own_ops(from)
        .into_iter()
        .filter(|(stream, _, _)| stream == s.bytes())
        .map(|(_, _, env)| env)
        .collect()
}

/// Delivers every one of `from`'s own envelopes to `to`: its device cert
/// first, which every other one is verified under, then the rest in order.
async fn deliver(from: &Core, to: &Core) {
    let mut ops = own_ops(from);
    ops.sort_by_key(|(_, kind, _)| kind != "device.cert");
    for (_, kind, env) in ops {
        if let Err(e) = to.apply_remote(&env).await {
            panic!(
                "{kind} from {:?} to {:?}: {e:?}",
                from.engine.keychain().device_id(),
                to.engine.keychain().device_id()
            );
        }
    }
}

/// A second device of `owner`'s account, paired in process, holding every
/// op `owner` wrote so far, and known to `owner` in turn.
async fn sibling(owner: &Core, dir: &std::path::Path) -> Core {
    let payload = owner
        .pair_device_in_process("sibling".into(), "test".into(), [0x71; 32], [0x72; 32])
        .unwrap();
    let sibling = Core::open(
        cfg(dir),
        Unlock::DevicePaired {
            root: VaultRootKey::from_bytes([2u8; 32]),
            paired: Some(Box::new(payload)),
        },
    )
    .await
    .unwrap();
    deliver(owner, &sibling).await;
    deliver(&sibling, owner).await;
    sibling
}

/// The share's cursors, as its next `Subscribe` names them.
fn cursors(recipient: &Core) -> Vec<([u8; 16], u64)> {
    recipient.sync_shared_subscriptions().unwrap()[0]
        .entry
        .cursors
        .iter()
        .map(|c| (c.device_id, c.last_applied_seq))
        .collect()
}

/// How many snapshot floors the replica of the share of `s` holds.
fn floors(recipient: &Core, owner: &Core, s: sunrise_id::EntityRef) -> i64 {
    recipient.shared_replicas.lock()[&(owner.identity_id(), *s.bytes())]
        .conn()
        .query_row("SELECT COUNT(*) FROM compaction_floor", [], |r| r.get(0))
        .unwrap()
}

/// A writer cert the record's own retained ops carry counts for every other
/// op it retains: one from before the share, which can never be read here,
/// does not hold the join back once its writer is believed.
#[tokio::test]
async fn a_writer_cert_in_the_record_counts_for_its_other_retained_ops() {
    use crate::engine::SnapshotApplied;
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let owner = account(dirs[0].path()).await;
    let bob = account(dirs[1].path()).await;
    let recipient = account(dirs[2].path()).await;
    let s = stream(&owner, "Garden").await;
    task(&owner, s, "before the share").await;
    // An earlier share, ended: the owner's cert under the epoch it rotated
    // away from is retained, and this share never reads that epoch.
    share_and_accept(&owner, s, &bob, None);
    owner.revoke_share(s, bob.identity_id()).unwrap();
    share_and_accept(&owner, s, &recipient, None);
    task(&owner, s, "after the share").await;
    let record = owner_record(&owner, s);
    // The share believes no writer until the record teaches it one.
    recipient
        .db
        .lock()
        .conn()
        .execute("DELETE FROM shared_stream_writers", [])
        .unwrap();

    let applied = recipient
        .apply_shared_snapshot(owner.identity_id(), *s.bytes(), &record)
        .unwrap();
    assert!(
        matches!(applied, SnapshotApplied::Applied { .. }),
        "{applied:?}"
    );
    assert_eq!(
        titles(&recipient, &owner, s),
        vec!["after the share", "before the share"]
    );
}

/// A record the share cannot verify is refused whole: one whose signature
/// fails, and one signed by a writer the share believes no cert of. Neither
/// joins a Task or raises a cursor or a floor.
#[tokio::test]
async fn a_shared_snapshot_with_a_bad_signature_or_an_unknown_writer_is_refused() {
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let owner = account(dirs[0].path()).await;
    let s = stream(&owner, "Garden").await;
    // Written before the pairing, so the sibling holds the Stream's key.
    task(&owner, s, "first").await;
    let theirs = sibling(&owner, dirs[1].path()).await;
    let recipient = account(dirs[2].path()).await;
    share_and_accept(&owner, s, &recipient, None);
    task(&owner, s, "one").await;
    apply_all(&recipient, &owner, s, &envelopes(&owner, s));
    task(&owner, s, "two").await;
    let (before, at) = (titles(&recipient, &owner, s), cursors(&recipient));
    let unchanged = |why: &str| {
        assert_eq!(titles(&recipient, &owner, s), before, "{why}");
        assert_eq!(cursors(&recipient), at, "{why}");
        assert_eq!(floors(&recipient, &owner, s), 0, "{why}");
    };

    let mut forged = owner_record(&owner, s);
    *forged.last_mut().unwrap() ^= 1;
    assert!(matches!(
        recipient.apply_shared_snapshot(owner.identity_id(), *s.bytes(), &forged),
        Err(CoreError::Engine(EngineError::SnapshotRefused { .. }))
    ));
    unchanged("a bad signature");

    // The sibling never learnt of the share, so logged no cert of its own
    // into the Stream, and its record carries none.
    task(&theirs, s, "theirs").await;
    let unknown = theirs
        .engine
        .write_stream_snapshot(&mut theirs.db.lock(), s.bytes())
        .unwrap()
        .expect("the sibling holds the Stream");
    assert!(matches!(
        recipient.apply_shared_snapshot(owner.identity_id(), *s.bytes(), &unknown),
        Err(CoreError::Engine(EngineError::UnknownDevice))
    ));
    unchanged("an unknown writer");
}

/// A retained op that waits on a cert still to come holds the record back:
/// nothing of it is joined and no floor or cursor rises past the op, so it
/// is not dropped when it is released. Once its writer's cert lands the op
/// applies, and the record then joins.
#[tokio::test]
async fn a_shared_snapshot_waits_for_the_cert_of_a_retained_ops_writer() {
    use crate::engine::SnapshotApplied;
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let owner = account(dirs[0].path()).await;
    let s = stream(&owner, "Garden").await;
    // Written before the pairing, so the sibling holds the Stream's key.
    task(&owner, s, "first").await;
    let theirs = sibling(&owner, dirs[1].path()).await;
    let recipient = account(dirs[2].path()).await;
    share_and_accept(&owner, s, &recipient, None);
    // The sibling has not learnt of the share, so logs no cert into the
    // Stream, and the owner holds the first member of its group alone: the
    // owner's record retains it, with no cert of its writer.
    let x = task_ref(&theirs, s, "x").await;
    let y = task_ref(&theirs, s, "y").await;
    complete_all(&theirs, &[x, y]).await;
    let written = own_in(&theirs, s);
    let (held, last) = written.split_at(written.len() - 1);
    for env in held {
        owner.apply_remote(env).await.unwrap();
    }
    let record = owner
        .engine
        .write_stream_snapshot(&mut owner.db.lock(), s.bytes())
        .unwrap()
        .expect("the owner holds the Stream");
    apply_all(&recipient, &owner, s, &own_in(&owner, s));
    let at = cursors(&recipient);

    assert_eq!(
        recipient
            .apply_shared_snapshot(owner.identity_id(), *s.bytes(), &record)
            .unwrap(),
        SnapshotApplied::Pending { missing: 1 }
    );
    assert_eq!(
        titles(&recipient, &owner, s),
        vec!["first"],
        "nothing is joined"
    );
    assert_eq!(cursors(&recipient), at, "no cursor rises");
    assert_eq!(floors(&recipient, &owner, s), 0, "no floor rises");

    // Told of the share, the sibling logs its cert at its next write.
    deliver(&owner, &theirs).await;
    task(&theirs, s, "z").await;
    let cert = own_ops(&theirs)
        .into_iter()
        .find(|(stream, kind, _)| stream == s.bytes() && kind == "stream.writer_cert")
        .map(|(_, _, env)| env)
        .expect("the sibling logged its cert");
    let released = recipient
        .apply_shared_envelope(owner.identity_id(), *s.bytes(), &cert)
        .unwrap();
    assert_eq!(released.waiting, 0, "the held member is released");
    assert!(matches!(
        recipient
            .apply_shared_snapshot(owner.identity_id(), *s.bytes(), &record)
            .unwrap(),
        SnapshotApplied::Applied { .. }
    ));
    assert_eq!(titles(&recipient, &owner, s), vec!["first", "x", "y"]);
    apply_all(&recipient, &owner, s, last);
    assert_eq!(done(&recipient, &owner, s), 2, "the group is whole");
}

/// The signing key [`sibling`]'s device was paired with.
fn sibling_key() -> sunrise_crypto::DeviceSigningKeyPair {
    sunrise_crypto::DeviceSigningKeyPair::from_secret_bytes(&[0x71; 32])
}

/// `envelope`, one of the sibling's, holding `inner` at `doc_schema_v`
/// instead: the same position in the same chain, written by another build.
fn rewritten(theirs: &Core, envelope: &[u8], inner: Vec<u8>, doc_schema_v: u32) -> Vec<u8> {
    let mut env = sunrise_crypto::decode_envelope(envelope).unwrap();
    let key = theirs
        .engine
        .keychain()
        .stream_keys_at(&env.stream_id, env.epoch)
        .remove(0);
    env.payload = inner;
    env.doc_schema_v = doc_schema_v;
    env.schema_fp = sunrise_cbor::version::doc_schema_fp_prefix(doc_schema_v);
    sunrise_crypto::seal_envelope(env, Some(&key), &sibling_key()).unwrap()
}

/// `{name: payload}`, an inner op as a newer build may have written it.
fn tagged(name: &str, payload: ciborium::value::Value) -> Vec<u8> {
    use ciborium::value::Value;
    let mut out = Vec::new();
    let op = Value::Map(vec![(Value::Text(name.into()), payload)]);
    ciborium::ser::into_writer(&op, &mut out).unwrap();
    out
}

/// A payload this build's `TaskCreate` does not decode.
fn undecodable() -> Vec<u8> {
    tagged("TaskCreate", "a task is no longer a map".into())
}

/// `envelope`'s own op with a field no build knows, nested past the bound
/// this build reads.
fn too_deep(theirs: &Core, envelope: &[u8]) -> Vec<u8> {
    use ciborium::value::Value;
    let inner = theirs.engine.keychain().open_op(envelope).unwrap();
    let mut op: Value = ciborium::de::from_reader(inner.as_slice()).unwrap();
    let nested = (0..sunrise_cbor::MAX_DOC_DEPTH).fold(Value::Null, |v, _| vec![v].into());
    let (_, payload) = &mut op.as_map_mut().unwrap()[0];
    payload
        .as_map_mut()
        .unwrap()
        .push(("zz_newer".into(), nested));
    let mut out = Vec::new();
    ciborium::ser::into_writer(&op, &mut out).unwrap();
    out
}

/// A `Patch` that writes a number over a Task's title.
fn ill_typed() -> Vec<u8> {
    use ciborium::value::Value;
    let set = Value::Map(vec![("set".into(), Value::Integer(7.into()))]);
    let patch = crate::inner_op::PatchPayload {
        target: sunrise_id::EntityRef::new(sunrise_id::EntityKind::Task, [0x71; 16]),
        create: true,
        origin: None,
        parents: None,
        group: None,
        fields: [("title".to_owned(), sunrise_domain::CborValue(set))].into(),
        unknown: sunrise_domain::Unknowns::new(),
    };
    crate::inner_op::encode_inner_op(&crate::inner_op::InnerOp::Patch(Box::new(patch))).unwrap()
}

/// `envelope`, a Task the sibling wrote, in each shape a newer build could
/// have written at its position that this build does not read.
fn unreadable_here(theirs: &Core, envelope: &[u8]) -> Vec<(&'static str, Vec<u8>)> {
    let this = u32::from(sunrise_cbor::version::DOC_SCHEMA_V);
    let cert =
        crate::inner_op::InnerOp::StreamWriterCert(crate::control_op::StreamWriterCertPayload {
            cert: b"a cert of another shape".to_vec(),
            chain: b"and a chain".to_vec(),
            unknown: sunrise_domain::Unknowns::new(),
        });
    let cert = crate::inner_op::encode_inner_op(&cert).unwrap();
    [
        ("an unknown kind", tagged("Hologram", "x".into()), this),
        ("nested too deep", too_deep(theirs, envelope), this),
        ("an undecodable payload", undecodable(), this + 1),
        ("an ill-typed patch", ill_typed(), this + 1),
        ("a cert that does not read", cert, this + 1),
    ]
    .map(|(what, inner, v)| (what, rewritten(theirs, envelope, inner, v)))
    .into()
}

/// An owner with a second device that wrote one Task into the shared Stream,
/// and the recipient, which has read none of the second device's ops.
struct SiblingWrote {
    owner: Core,
    theirs: Core,
    recipient: Core,
    s: sunrise_id::EntityRef,
    /// The second device's writer cert, in the Stream.
    cert: Vec<u8>,
    /// Its Task, `edit`.
    edit: Vec<u8>,
}

impl SiblingWrote {
    async fn new(dirs: &[tempfile::TempDir; 3]) -> Self {
        let owner = account(dirs[0].path()).await;
        let s = stream(&owner, "Garden").await;
        // Written before the pairing, so the sibling holds the Stream's key.
        task(&owner, s, "first").await;
        let theirs = sibling(&owner, dirs[1].path()).await;
        let recipient = account(dirs[2].path()).await;
        share_and_accept(&owner, s, &recipient, None);
        apply_all(&recipient, &owner, s, &own_in(&owner, s));
        // Told of the share, the sibling logs its cert at its next write.
        deliver(&owner, &theirs).await;
        task(&theirs, s, "edit").await;
        let [cert, edit] = own_in(&theirs, s).try_into().expect("a cert and a Task");
        Self {
            owner,
            theirs,
            recipient,
            s,
            cert,
            edit,
        }
    }

    /// The owner's record of the Stream once it received `edit` in its log,
    /// which it cannot read either and so retains.
    async fn record_retaining(&self, edit: &[u8]) -> Vec<u8> {
        self.owner.apply_remote(&self.cert).await.unwrap();
        self.owner.apply_remote(edit).await.unwrap();
        self.owner
            .engine
            .write_stream_snapshot(&mut self.owner.db.lock(), self.s.bytes())
            .unwrap()
            .expect("the owner holds the Stream")
    }

    fn join(&self, record: &[u8]) -> Result<crate::engine::SnapshotApplied, CoreError> {
        self.recipient
            .apply_shared_snapshot(self.owner.identity_id(), *self.s.bytes(), record)
    }

    fn offer(&self, envelope: &[u8]) -> Result<crate::core::SharedApplied, CoreError> {
        self.recipient
            .apply_shared_envelope(self.owner.identity_id(), *self.s.bytes(), envelope)
    }

    fn titles(&self) -> Vec<String> {
        titles(&self.recipient, &self.owner, self.s)
    }

    /// How far the replica holds the second device's ops: its cert is 1 and
    /// `edit` is 2.
    fn cursor(&self) -> u64 {
        let device = self.theirs.engine.keychain().device_id();
        cursors(&self.recipient)
            .into_iter()
            .find_map(|(d, seq)| (d == device).then_some(seq))
            .unwrap_or(0)
    }
}

/// A record that retains an op this build cannot read is held back, whatever
/// makes it unreadable (ADR-0083 §3 and §4): joining would raise the cursor
/// and the floor past an op the replica never logged, and the build that
/// reads it would find it covered. Offered in a shape this build reads, as
/// after the update, it applies.
#[tokio::test]
async fn a_shared_snapshot_is_held_back_by_an_op_only_a_newer_build_reads() {
    for n in 0..5 {
        let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
        let t = SiblingWrote::new(&dirs).await;
        let (what, unread) = unreadable_here(&t.theirs, &t.edit).swap_remove(n);
        let record = t.record_retaining(&unread).await;
        for _ in 0..2 {
            let joined = t.join(&record);
            assert!(
                matches!(joined, Err(CoreError::Engine(EngineError::NewerBuild(_)))),
                "{what}: {joined:?}"
            );
            assert_eq!(t.cursor(), 1, "{what}: the cursor stays below the op");
            assert_eq!(floors(&t.recipient, &t.owner, t.s), 0, "{what}");
        }
        assert_eq!(t.titles(), ["first"], "{what}");

        assert_eq!(t.offer(&t.edit).unwrap().applied, 1, "{what}");
        assert_eq!(t.cursor(), 2, "{what}");
        assert_eq!(t.titles(), ["edit", "first"], "{what}");
    }
}

/// The record a build was held back by joins once that build is updated, and
/// the op it could not read is in the replica: the same record, the same
/// bytes, read by a build without the kind and then by one with it.
#[tokio::test]
async fn the_record_that_held_an_older_build_back_joins_after_the_update() {
    use crate::engine::SnapshotApplied;
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let t = SiblingWrote::new(&dirs).await;
    // In the record's state, and never delivered to the recipient.
    task(&t.owner, t.s, "folded").await;
    let record = {
        // The rebuild a test runs after each write reads the whole log, the
        // ops this build applied before it forgot the kind included.
        let _paused = crate::engine::pause_rebuild_check();
        let _older = crate::inner_op::older_build::without("Patch");
        let record = t.record_retaining(&t.edit).await;
        assert!(matches!(
            t.join(&record),
            Err(CoreError::Engine(EngineError::NewerBuild(_)))
        ));
        assert_eq!((t.cursor(), t.titles()), (1, vec!["first".into()]));
        record
    };
    assert!(matches!(
        t.join(&record).unwrap(),
        SnapshotApplied::Applied { .. }
    ));
    assert_eq!(t.titles(), ["edit", "first", "folded"]);
    assert_eq!(t.cursor(), 2);
    assert_eq!(t.join(&record).unwrap(), SnapshotApplied::Covered);
}

/// ADR-0083 §3, for one envelope: an op of the owner's that this build cannot
/// read, but another may, is reported and not logged, so the cursor stays
/// below it and it is asked for again. The same payload at this build's own
/// schema is corruption and is refused.
#[tokio::test]
async fn an_unreadable_shared_op_is_reported_and_leaves_the_cursor_below_it() {
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let t = SiblingWrote::new(&dirs).await;
    t.offer(&t.cert).unwrap();
    let this = u32::from(sunrise_cbor::version::DOC_SCHEMA_V);
    for (what, inner, v) in [
        ("an undecodable payload", undecodable(), this + 1),
        ("nested too deep", too_deep(&t.theirs, &t.edit), this),
        (
            "nested too deep, newer",
            too_deep(&t.theirs, &t.edit),
            this + 1,
        ),
    ] {
        let got = t.offer(&rewritten(&t.theirs, &t.edit, inner, v)).unwrap();
        assert_eq!(
            got.read,
            SharedRead::Op {
                device_id: t.theirs.engine.keychain().device_id(),
                seq: 2,
                kind: "unknown",
            },
            "{what}"
        );
        assert_eq!((got.applied, got.waiting), (0, 0), "{what}");
        assert_eq!(t.cursor(), 1, "{what}");
    }
    let refused = t.offer(&rewritten(&t.theirs, &t.edit, undecodable(), this));
    assert!(
        matches!(
            refused,
            Err(CoreError::Engine(EngineError::RemoteOpInvalid(_)))
        ),
        "{refused:?}"
    );
    assert_eq!(t.cursor(), 1);
    // A reported op whose signature does not verify is refused, not reported.
    let forged = forged(&rewritten(&t.theirs, &t.edit, undecodable(), this + 1));
    assert!(t.offer(&forged).is_err());

    assert_eq!(t.offer(&t.edit).unwrap().applied, 1, "asked for again");
    assert_eq!((t.cursor(), t.titles().len()), (2, 2));
}

/// A retained envelope that does not decode has no position to compare with
/// the replica's, so the record is refused, as the vault refuses one, rather
/// than joined past it.
#[tokio::test]
async fn a_shared_snapshot_retaining_an_undecodable_envelope_is_refused() {
    let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
    let t = SiblingWrote::new(&dirs).await;
    let record = t.record_retaining(&t.edit).await;
    let odd = t.owner.engine.resealed_body(&record, |_, retained| {
        retained.push(b"an envelope of another format".to_vec());
    });
    let joined = t.join(&odd);
    assert!(
        matches!(
            joined,
            Err(CoreError::Engine(EngineError::SnapshotRefused { .. }))
        ),
        "{joined:?}"
    );
    assert_eq!(floors(&t.recipient, &t.owner, t.s), 0);
    assert!(t.join(&record).is_ok());
}
