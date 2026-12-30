//! The first open after a restore, on the paths a relay test cannot reach
//! (ADR-0079): a parked op, a replay that fails, and a replaced file damaged
//! part way through.

use super::*;
use sunrise_domain::{StreamDraft, TaskDraft};
use sunrise_id::EntityRef;

fn root(byte: u8) -> VaultRootKey {
    VaultRootKey::from_bytes([byte; 32])
}

async fn reopen(dir: &std::path::Path, root_byte: u8) -> Core {
    let unlock = Unlock::DevicePaired {
        root: root(root_byte),
        paired: None,
    };
    Core::open(cfg(dir), unlock).await.unwrap()
}

async fn stream(core: &Core, name: &str) -> EntityRef {
    core.submit(Command::CreateStream(StreamDraft {
        name: name.into(),
        ..Default::default()
    }))
    .await
    .unwrap()
    .entity
}

async fn task(core: &Core, stream: EntityRef, title: &str) -> EntityRef {
    core.submit(Command::CreateTask(TaskDraft {
        title: title.into(),
        stream_id: Some(stream),
        ..Default::default()
    }))
    .await
    .unwrap()
    .entity
}

async fn reads(core: &Core, id: EntityRef, title: &str) -> bool {
    format!("{:?}", core.query(Query::EntityById(id)).await).contains(title)
}

/// `f` on the closed vault file at `path`.
fn on_file<T>(
    path: &std::path::Path,
    root_byte: u8,
    f: impl FnOnce(&rusqlite::Connection) -> T,
) -> T {
    f(Db::open(path, &root(root_byte)).unwrap().conn())
}

fn count(core: &Core, sql: &str) -> i64 {
    core.db
        .lock()
        .conn()
        .query_row(sql, [], |r| r.get(0))
        .unwrap()
}

/// `stream`'s id as the inside of an SQL blob literal.
fn hex(stream: EntityRef) -> String {
    format!("{:032X}", u128::from_be_bytes(*stream.bytes()))
}

fn in_stream(table: &str, stream: EntityRef) -> String {
    let id = hex(stream);
    format!("SELECT COUNT(*) FROM {table} WHERE stream_id = X'{id}'")
}

/// As if the relay had acknowledged everything sent so far.
fn acknowledge_all(core: &Core) {
    core.db
        .lock()
        .conn()
        .execute("UPDATE outbox SET acked_at_ms = 1", [])
        .unwrap();
}

/// `from`'s envelopes logged after row `after`: those in `stream`, and the
/// others, which carry its key. Its certs first: the rest are verified under
/// them.
fn sent_after(from: &Core, after: i64, stream: EntityRef) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let db = from.db.lock();
    let mut stmt = db
        .conn()
        .prepare(
            "SELECT stream_id, envelope FROM ops WHERE rowid > ?
             ORDER BY inner_kind <> 'device.cert', rowid",
        )
        .unwrap();
    let rows: Vec<(Vec<u8>, Vec<u8>)> = stmt
        .query_map([after], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let (inside, outside): (Vec<_>, Vec<_>) =
        rows.into_iter().partition(|(id, _)| id == stream.bytes());
    let envelopes = |rows: Vec<(_, Vec<u8>)>| rows.into_iter().map(|(_, e)| e).collect();
    (envelopes(inside), envelopes(outside))
}

/// An owner and its paired sibling, each holding the other's log so far.
async fn paired(owner_dir: &std::path::Path, dir: &std::path::Path) -> (Core, Core) {
    let owner = Core::open(cfg(owner_dir), unlock()).await.unwrap();
    let payload = owner
        .pair_device_in_process("Phone".into(), "ios".into(), [0x71; 32], [0x72; 32])
        .unwrap();
    let sibling = Core::open(
        cfg(dir),
        Unlock::DevicePaired {
            root: root(2),
            paired: Some(Box::new(payload)),
        },
    )
    .await
    .unwrap();
    let nowhere = EntityRef::new(sunrise_id::EntityKind::Stream, [0xff; 16]);
    for env in sent_after(&owner, 0, nowhere).1 {
        sibling.apply_remote(&env).await.unwrap();
    }
    // The sibling's cert, so the owner seals it the keys it mints from here.
    for env in sent_after(&sibling, 0, nowhere).1 {
        owner.apply_remote(&env).await.unwrap();
    }
    (owner, sibling)
}

/// An op that was waiting for its key in the replaced vault still waits for it
/// after the restore, and the key releases it. The relay may have evicted it.
#[tokio::test]
async fn an_op_parked_after_the_copy_is_still_parked_after_the_restore() {
    let (owner_dir, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (owner, sibling) = paired(owner_dir.path(), dir.path()).await;
    let snap = sibling.create_snapshot().unwrap();
    let before = count(&owner, "SELECT MAX(rowid) FROM ops");
    let s = stream(&owner, "Made after the copy").await;
    let t = task(&owner, s, "Waiting for its key").await;
    let (inside, keys) = sent_after(&owner, before, s);
    for env in &inside {
        sibling.apply_remote(env).await.unwrap();
    }
    let parked = in_stream("deferred_ops", s);
    let n = count(&sibling, &parked);
    assert!(n > 0, "the key has not arrived");
    sibling.close().await.unwrap();

    Core::restore_snapshot(&cfg(dir.path()), &snap.id).unwrap();
    let sibling = reopen(dir.path(), 2).await;
    assert_eq!(count(&sibling, &parked), n);
    for env in &keys {
        sibling.apply_remote(env).await.unwrap();
    }
    assert_eq!(count(&sibling, &parked), 0);
    assert!(reads(&sibling, t, "Waiting for its key").await);
    sibling.close().await.unwrap();
    owner.close().await.unwrap();
}

/// The other way round: the copy has the op parked, and its key arrived after
/// the copy. The key is carried over, so nothing else would release the op.
#[tokio::test]
async fn a_carried_key_releases_what_the_copy_had_parked() {
    let (owner_dir, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (owner, sibling) = paired(owner_dir.path(), dir.path()).await;
    let before = count(&owner, "SELECT MAX(rowid) FROM ops");
    let s = stream(&owner, "Made before the copy").await;
    let t = task(&owner, s, "Its key came later").await;
    let (inside, keys) = sent_after(&owner, before, s);
    for env in &inside {
        sibling.apply_remote(env).await.unwrap();
    }
    let snap = sibling.create_snapshot().unwrap();
    for env in &keys {
        sibling.apply_remote(env).await.unwrap();
    }
    sibling.close().await.unwrap();

    Core::restore_snapshot(&cfg(dir.path()), &snap.id).unwrap();
    let sibling = reopen(dir.path(), 2).await;
    assert_eq!(count(&sibling, &in_stream("deferred_ops", s)), 0);
    assert!(reads(&sibling, t, "Its key came later").await);
    sibling.close().await.unwrap();
    owner.close().await.unwrap();
}

/// A replay this vault's own storage stops is tried again at the next open,
/// and an op the first try applied but could not queue is queued by the
/// second.
#[tokio::test]
async fn a_replay_that_fails_is_finished_by_the_next_open() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault.db");
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    acknowledge_all(&core);
    let snap = core.create_snapshot().unwrap();
    let s = stream(&core, "Never sent").await;
    let t = task(&core, s, "Never sent either").await;
    let (ops, queued) = (in_stream("ops", s), in_stream("outbox", s));
    let n = count(&core, &ops);
    assert!(n > 0 && count(&core, &queued) == n);
    core.close().await.unwrap();

    Core::restore_snapshot(&cfg(dir.path()), &snap.id).unwrap();
    let id = hex(s);
    on_file(&vault, 1, |c| {
        c.execute_batch(&format!(
            "CREATE TRIGGER full BEFORE INSERT ON outbox WHEN NEW.stream_id = X'{id}'
             BEGIN SELECT RAISE(ABORT, 'full'); END"
        ))
        .unwrap();
    });
    let core = reopen(dir.path(), 1).await;
    assert_eq!((count(&core, &ops), count(&core, &queued)), (1, 0));
    assert_eq!(Db::replaced_by_restore(&vault).unwrap().len(), 1);
    core.close().await.unwrap();

    on_file(&vault, 1, |c| c.execute_batch("DROP TRIGGER full").unwrap());
    let core = reopen(dir.path(), 1).await;
    assert_eq!((count(&core, &ops), count(&core, &queued)), (n, n));
    assert!(reads(&core, t, "Never sent either").await);
    assert!(Db::replaced_by_restore(&vault).unwrap().is_empty());
    core.close().await.unwrap();
}

/// A note that cannot be read fails the open: going on without it could sign a
/// position twice. Once it can be, the vault opens.
#[tokio::test]
async fn a_restore_note_that_cannot_be_read_fails_the_open() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault.db");
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    core.close().await.unwrap();

    let note = dir.path().join("vault.db.replaced-by-restore");
    std::fs::create_dir(&note).unwrap();
    let opened = Core::open(cfg(dir.path()), unlock()).await;
    assert!(matches!(
        opened,
        Err(CoreError::Db(DbError::Restore { backup, .. })) if backup == vault
    ));

    std::fs::remove_dir(&note).unwrap();
    let core = reopen(dir.path(), 1).await;
    core.close().await.unwrap();
}

/// A replaced file damaged part way through gives what comes before the
/// damage, and the position of what comes after it is still not used again.
#[tokio::test]
async fn a_replaced_vault_damaged_part_way_gives_what_it_can() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    let s = stream(&core, "Errands").await;
    acknowledge_all(&core);
    let snap = core.create_snapshot().unwrap();
    let whole = task(&core, s, "Before the damage").await;
    let damaged = task(&core, s, "In the damage").await;
    let top = in_stream("ops", s).replace("COUNT(*)", "MAX(seq)");
    let used = count(&core, &top);
    core.close().await.unwrap();

    let aside = Core::restore_snapshot(&cfg(dir.path()), &snap.id)
        .unwrap()
        .unwrap();
    on_file(&aside, 1, |c| {
        let hit = c
            .execute(
                "UPDATE ops SET envelope = 5
                 WHERE rowid = (SELECT MAX(rowid) FROM ops WHERE stream_id = ?)",
                [&s.bytes()[..]],
            )
            .unwrap();
        assert_eq!(hit, 1);
    });
    let core = reopen(dir.path(), 1).await;
    assert!(reads(&core, whole, "Before the damage").await);
    assert!(!reads(&core, damaged, "In the damage").await);
    let vault = dir.path().join("vault.db");
    assert!(Db::replaced_by_restore(&vault).unwrap().is_empty());
    task(&core, s, "After the restore").await;
    assert!(count(&core, &top) > used);
    core.close().await.unwrap();
}

/// **An upgrade takes back what an old certificate did** (#1643). An older build let a
/// certificate of the replaced identity that came late put a member back under it. The open
/// moves that member to the identity in force again. It moves nobody else: not a device that
/// was removed since, and not one that is certified by the old identity alone.
#[tokio::test]
async fn an_open_returns_a_member_that_an_old_certificate_moved_back() {
    let dir = tempfile::tempdir().unwrap();
    let core = reopen(dir.path(), 5).await;
    let under = |core: &Core, device: u8| -> Vec<u8> {
        let sql = "SELECT identity_id FROM devices WHERE device_id = ?1";
        let db = core.db.lock();
        let row = db.conn().query_row(sql, [&[device; 16][..]], |r| r.get(0));
        row.unwrap()
    };
    let (member, removed, made_up) = (0x51, 0x52, 0x53);
    let old = core.engine.keychain().identity_id();
    let cert = |core: &Core, device: u8| {
        let keys = core.engine.keychain();
        let (sign, dh) = ([device; 32], [device ^ 0xff; 32]);
        keys.issue_cert_for([device; 16], sign, dh, "Phone", "ios", 1)
            .unwrap()
    };
    let put = |core: &Core, device: u8, cert: &[u8]| {
        let sql = "INSERT OR REPLACE INTO devices (device_id, cert_blob, nickname, platform,
                       created_at_ms, identity_id, d_d_pub)
                   VALUES (?1, ?2, 'Renamed', 'ios', 1, ?3, ?4)";
        let dh = [device ^ 0xff; 32];
        let row = rusqlite::params![&[device; 16][..], cert, &old[..], &dh[..]];
        core.db.lock().conn().execute(sql, row).unwrap();
    };
    let certs = [member, removed, made_up].map(|d| (d, cert(&core, d)));
    for (device, cert) in &certs[..2] {
        put(&core, *device, cert);
    }
    core.submit(Command::RevokeDevice {
        device_id: EntityRef::new(EntityKind::Device, [removed; 16]),
        reason: crate::RevokeReason::Lost,
    })
    .await
    .unwrap();
    let head = core.engine.keychain().identity_id();
    assert_ne!(head, old, "the removal replaced the identity");
    assert_eq!(under(&core, member), head);
    for (device, cert) in &certs {
        put(&core, *device, cert);
    }
    drop(core);

    let core = reopen(dir.path(), 5).await;
    assert_eq!(under(&core, member), head);
    assert_eq!(under(&core, removed), old);
    assert_eq!(under(&core, made_up), old);
    let cut = |device: u8| {
        let sql = format!(
            "SELECT count(*) FROM cut_off_devices WHERE device_id = x'{}'",
            format!("{device:02x}").repeat(16)
        );
        count(&core, &sql) == 1
    };
    assert_eq!([member, removed, made_up].map(cut), [false, true, true]);
    let named = "SELECT count(*) FROM devices WHERE nickname = 'Renamed'";
    assert_eq!(count(&core, named), 3, "a rename is kept");
}
