//! The tests of the migrations that built shared Streams (0056 to 0059), each
//! over the committed fixture at the version before it: the held share keys
//! and relay grants, the readers of a shared Stream, the index that finds a
//! share grant in the log, and the envelopes waiting on a reader.

use std::fs;

use super::contents::VAULT_META_STREAM;
use super::{fixture_dir, fixture_key, fixture_name, open_migrated, row_count, stamped_storage_v};
use crate::db::Db;

/// Migration 0056 (#1335) over a real v55 vault: the held share keys and the
/// outgoing shares' relay grant ids start empty, `stream_keys` keeps every
/// row the fixture holds, and a held key at an epoch `stream_keys` also has
/// for the same Stream id sits beside it rather than colliding with it.
#[test]
fn a_v55_vault_gains_empty_share_tables_beside_its_own_stream_keys() {
    let (_dir, db) = open_migrated(&fixture_name(55));
    assert_eq!(row_count(&db, "held_share_keys"), 0);
    assert_eq!(row_count(&db, "share_relay_grants"), 0);
    let own_keys = row_count(&db, "stream_keys");
    assert!(own_keys > 0, "the fixture's own Stream keys survive");

    let (stream_id, epoch, wrapped): (Vec<u8>, i64, Vec<u8>) = db
        .conn()
        .query_row(
            "SELECT stream_id, epoch, wrapped FROM stream_keys LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO held_share_keys (granter_identity_id, stream_id, epoch, wrapped,
                 relay_grant_id, name, color, expires_at_ms, accepted_at_ms)
             VALUES (X'01', ?1, ?2, ?3, X'02', 'Garden', 'teal', NULL, 1)",
            rusqlite::params![stream_id, epoch, wrapped],
        )
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO share_relay_grants (stream_id, recipient_identity_id,
                 relay_grant_id, created_at_ms)
             VALUES (?1, X'03', X'04', 1)",
            rusqlite::params![stream_id],
        )
        .unwrap();
    assert_eq!(row_count(&db, "stream_keys"), own_keys);
    assert_eq!(row_count(&db, "held_share_keys"), 1);
    assert_eq!(row_count(&db, "share_relay_grants"), 1);
}

/// Migration 0057 (#1337) over a real v56 vault: the shared-Stream readers
/// and what they believe start empty, the held share keys the fixture holds
/// survive, and a reader keyed like a held share sits beside it.
#[test]
fn a_v56_vault_gains_empty_shared_stream_readers_beside_its_held_shares() {
    let (_dir, db) = open_migrated(&fixture_name(56));
    for table in [
        "shared_stream_readers",
        "shared_stream_identities",
        "shared_stream_writers",
        "shared_stream_pending",
    ] {
        assert_eq!(row_count(&db, table), 0, "{table} starts empty");
    }
    let held = row_count(&db, "held_share_keys");
    assert!(held > 0, "the fixture's held share keys survive");

    let (granter, stream_id): (Vec<u8>, Vec<u8>) = db
        .conn()
        .query_row(
            "SELECT granter_identity_id, stream_id FROM held_share_keys LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO shared_stream_readers (granter_identity_id, stream_id,
                 granter_id_s_pub, grant_revoked_at_ms)
             VALUES (?1, ?2, X'05', NULL)",
            rusqlite::params![granter, stream_id],
        )
        .unwrap();
    db.conn()
        .execute(
            "INSERT INTO shared_stream_pending (granter_identity_id, stream_id,
                 device_id, seq, envelope, received_at_ms)
             VALUES (?1, ?2, X'06', 1, X'07', 1)",
            rusqlite::params![granter, stream_id],
        )
        .unwrap();
    assert_eq!(row_count(&db, "held_share_keys"), held);
    assert_eq!(row_count(&db, "shared_stream_readers"), 1);
    assert_eq!(row_count(&db, "shared_stream_pending"), 1);
}

/// Migration 0058 (#1339) over a real v57 vault whose log holds no share
/// grant: the index on `ops (stream_id, inner_kind)` exists and a read of
/// one stream's ops by kind seeks it, the op log survives, and no Stream is
/// named.
#[test]
fn a_v57_vault_without_a_share_grant_gains_the_kind_index_and_names_no_stream() {
    let (_dir, db) = open_migrated(&fixture_name(57));
    let indexed: bool = db
        .conn()
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master
                 WHERE type = 'index' AND name = 'ops_by_stream_inner_kind')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(indexed);
    assert_eq!(row_count(&db, "ops"), 1, "the fixture's op survives");
    assert_eq!(row_count(&db, "share_named_streams"), 0);

    let plan: Vec<String> = db
        .conn()
        .prepare(
            "EXPLAIN QUERY PLAN SELECT 1 FROM ops
             WHERE stream_id = ? AND inner_kind = 'share.grant'",
        )
        .unwrap()
        .query_map([&VAULT_META_STREAM[..]], |r| r.get(3))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert!(
        plan.iter().any(|p| p.contains("ops_by_stream_inner_kind")),
        "the read by stream and kind seeks the index: {plan:?}"
    );
}

/// Migration 0058 (#1339) over a v57 vault whose log already holds a share
/// grant: the Stream the grant names is sealed inside its envelope, so the
/// set holds only the empty blob that stands for every Stream.
#[test]
fn a_v57_vault_with_a_share_grant_names_every_stream_until_the_engine_reads_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let name = fixture_name(57);
    let path = dir.path().join(&name);
    fs::copy(fixture_dir().join(&name), &path).expect("copy");
    {
        let raw = Db::open_unmigrated(&path, &fixture_key()).expect("key the copy");
        assert_eq!(stamped_storage_v(&raw), 57);
        raw.conn()
            .execute(
                "UPDATE ops SET stream_id = ?, inner_kind = 'share.grant', target_kind = 'person'",
                [&VAULT_META_STREAM[..]],
            )
            .unwrap();
    }
    let db = Db::open(&path, &fixture_key()).expect("migrate the copy");
    let named: Vec<Vec<u8>> = db
        .conn()
        .prepare("SELECT stream_id FROM share_named_streams")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(named, vec![Vec::<u8>::new()]);
}

/// Migration 0059 (#1346) over a real v58 vault: the waiting envelope the
/// fixture holds is copied as it is, and another envelope claiming the same
/// device and `seq` now sits beside it, while the same bytes again are still
/// one row.
#[test]
fn a_v58_vaults_waiting_envelope_survives_and_a_sibling_sits_beside_it() {
    let (_dir, db) = open_migrated(&fixture_name(58));
    let kept = pending_rows(&db);
    assert_eq!(kept.len(), 1, "the fixture's waiting envelope survives");
    let (granter, stream_id, device_id, seq, envelope, received_at_ms) = kept[0].clone();
    assert_eq!(envelope, b"pending envelope".to_vec());
    assert_eq!((seq, received_at_ms), (4, 200));

    let keep = |bytes: &[u8]| -> usize {
        db.conn()
            .execute(
                "INSERT OR IGNORE INTO shared_stream_pending (granter_identity_id, stream_id,
                     device_id, seq, envelope, received_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, 201)",
                rusqlite::params![granter, stream_id, device_id, seq, bytes],
            )
            .unwrap()
    };
    assert_eq!(keep(b"another envelope"), 1, "a sibling is kept beside it");
    assert_eq!(keep(&envelope), 0, "the same bytes are one row");
    let after = pending_rows(&db);
    assert_eq!(after.len(), 2);
    assert_eq!(after[1], kept[0], "the copied row is unchanged");
}

/// A row of `shared_stream_pending`, every column in its declared order.
type Pending = (Vec<u8>, Vec<u8>, Vec<u8>, i64, Vec<u8>, i64);

/// Every waiting row, ordered by its envelope's bytes.
fn pending_rows(db: &Db) -> Vec<Pending> {
    db.conn()
        .prepare(
            "SELECT granter_identity_id, stream_id, device_id, seq, envelope, received_at_ms
             FROM shared_stream_pending ORDER BY envelope",
        )
        .unwrap()
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}
