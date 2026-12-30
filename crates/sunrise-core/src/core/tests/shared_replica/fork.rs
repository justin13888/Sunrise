//! A shared Stream in which a device of the owner's has two histories (#1647).

use super::*;
use crate::engine::SnapshotApplied;

/// `dir`'s vault, copied and opened a second time.
async fn copied(dir: &std::path::Path, to: &std::path::Path) -> Core {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
        }
    }
    paired_again(to).await
}

async fn paired_again(dir: &std::path::Path) -> Core {
    let root = VaultRootKey::from_bytes([2u8; 32]);
    Core::open(cfg(dir), Unlock::DevicePaired { root, paired: None })
        .await
        .unwrap()
}

/// A record of all `core` holds in `s`, as it would pin one.
fn record_of(core: &Core, s: sunrise_id::EntityRef) -> Vec<u8> {
    acknowledged(core);
    core.seal_snapshot(*s.bytes()).unwrap().unwrap().record
}

/// The relay has acknowledged everything `core` sent.
fn acknowledged(core: &Core) {
    let db = core.db.lock();
    db.conn()
        .execute("UPDATE outbox SET acked_at_ms = 1", [])
        .unwrap();
}

/// The owner's next record has the other side of the fork, and states the same places as
/// the one the recipient caught up from.
#[tokio::test]
async fn a_recipient_gets_the_side_of_a_fork_a_later_record_adds() {
    let dirs = [(); 4].map(|()| tempfile::tempdir().unwrap());
    let owner = account(dirs[0].path()).await;
    let recipient = account(dirs[1].path()).await;
    let s = stream(&owner, "Garden").await;
    let one = sibling(&owner, dirs[2].path()).await;
    one.close().await.unwrap();
    let other = copied(dirs[2].path(), dirs[3].path()).await;
    let one = paired_again(dirs[2].path()).await;
    share_and_accept(&owner, s, &recipient, None);
    deliver(&owner, &one).await;
    deliver(&owner, &other).await;
    task(&one, s, "One side").await;
    task(&other, s, "The other").await;
    for op in own_in(&one, s) {
        owner.apply_remote(&op).await.unwrap();
    }
    let join = |record: &[u8]| {
        recipient
            .apply_shared_snapshot(owner.identity_id(), *s.bytes(), record)
            .unwrap()
    };
    let first = join(&record_of(&owner, s));
    assert!(
        matches!(first, SnapshotApplied::Applied { .. }),
        "{first:?}"
    );
    assert_eq!(titles(&recipient, &owner, s), ["One side"]);
    let before = cursors(&recipient);

    let fork = owner.join_fork(&record_of(&other, s)).unwrap();
    assert!(!fork.raised && fork.forks.len() == 1);
    let both = record_of(&owner, s);
    assert_eq!(join(&both), SnapshotApplied::Covered);
    assert_eq!(titles(&recipient, &owner, s), ["One side", "The other"]);
    assert_eq!(cursors(&recipient), before);
}
