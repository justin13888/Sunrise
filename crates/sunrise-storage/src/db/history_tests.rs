//! `schema_history`: which build ran each migration, and when.

use super::{Db, MigrationRecord, MigrationStamp};
use crate::migrations::{BASELINE_STORAGE_V, MIGRATIONS};
use sunrise_cbor::version::STORAGE_V;
use sunrise_crypto::keys::VaultRootKey;

fn vault_key() -> VaultRootKey {
    VaultRootKey::from_bytes([0xab; 32])
}

const STAMP: MigrationStamp<'static> = MigrationStamp {
    commit: "0123456789abcdef0123456789abcdef01234567-dirty",
    now_ms: 1_765_000_000_000,
};

fn record(storage_v: u32, stamp: MigrationStamp<'_>) -> MigrationRecord {
    MigrationRecord {
        storage_v,
        applied_at_ms: stamp.now_ms,
        commit: stamp.commit.to_owned(),
    }
}

fn applied_at(db: &Db) -> u64 {
    db.conn()
        .query_row("SELECT applied_at_ms FROM schema_meta", [], |r| r.get(0))
        .unwrap()
}

/// A fresh vault records every migration from the baseline on, the ones that
/// ran before `schema_history` existed included, under the opener's stamp.
#[test]
fn a_fresh_vault_records_every_migration_under_the_stamp() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open_stamped(&dir.path().join("vault.db"), &vault_key(), STAMP).unwrap();
    let expected: Vec<MigrationRecord> = MIGRATIONS.iter().map(|m| record(m.id, STAMP)).collect();
    assert_eq!(db.migration_history().unwrap(), expected);
    assert_eq!(expected[0].storage_v, BASELINE_STORAGE_V);
    assert_eq!(expected.last().unwrap().storage_v, u32::from(STORAGE_V));
    assert_eq!(
        applied_at(&db),
        STAMP.now_ms,
        "schema_meta takes the clock too"
    );
}

/// An upgrade records the migrations it ran and nothing before them, and a
/// later open at the current version records nothing more.
#[test]
fn an_upgrade_records_only_what_it_ran_and_a_current_open_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vault.db");
    let from = u32::from(STORAGE_V) - 1;
    drop(Db::create_at_storage_v(&path, &vault_key(), from).unwrap());

    let db = Db::open_stamped(&path, &vault_key(), STAMP).unwrap();
    let ran = vec![record(u32::from(STORAGE_V), STAMP)];
    assert_eq!(db.migration_history().unwrap(), ran);
    drop(db);

    let later = MigrationStamp {
        commit: "fedcba9876543210fedcba9876543210fedcba98",
        now_ms: STAMP.now_ms + 1,
    };
    let db = Db::open_stamped(&path, &vault_key(), later).unwrap();
    assert_eq!(db.migration_history().unwrap(), ran);
    assert_eq!(
        applied_at(&db),
        STAMP.now_ms,
        "a current open stamps nothing"
    );
}

/// The opens with no stamp record that they had none, rather than nothing.
#[test]
fn an_open_without_a_stamp_records_unknown() {
    let db = Db::open_memory(&vault_key()).unwrap();
    let history = db.migration_history().unwrap();
    assert_eq!(history.len(), MIGRATIONS.len());
    assert!(history
        .iter()
        .all(|r| r.commit == "unknown" && r.applied_at_ms == 0));

    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("vault.db"), &vault_key()).unwrap();
    assert_eq!(
        db.migration_history().unwrap(),
        MIGRATIONS
            .iter()
            .map(|m| record(m.id, MigrationStamp::UNKNOWN))
            .collect::<Vec<_>>()
    );
}

/// The repair's open migrates as the ordinary one does, so it records the
/// same way.
#[test]
fn the_repair_open_records_its_migration() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vault.db");
    drop(Db::create_at_storage_v(&path, &vault_key(), u32::from(STORAGE_V) - 1).unwrap());
    let db = Db::open_for_repair_stamped(&path, &vault_key(), STAMP).unwrap();
    assert_eq!(
        db.migration_history().unwrap(),
        vec![record(u32::from(STORAGE_V), STAMP)]
    );
}
