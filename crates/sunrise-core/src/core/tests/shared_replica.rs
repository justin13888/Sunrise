//! A recipient applies the owner's shared Stream in a replica of its own,
//! keeping what it believes in the vault (ADR-0076 §3 and §4).

use super::*;
use crate::core::{SharedPending, SharedRead};
use sunrise_domain::{StreamDraft, TaskDraft};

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

/// A decline removes the share's reader and its replica file with its keys.
#[tokio::test]
async fn dropping_a_share_removes_its_replica() {
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (owner, recipient) = (account(da.path()).await, account(db.path()).await);
    let s = stream(&owner, "Garden").await;
    share_and_accept(&owner, s, &recipient, None);
    task(&owner, s, "one").await;
    apply_all(&recipient, &owner, s, &envelopes(&owner, s));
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
