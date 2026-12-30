//! Migrations 0068 and 0069, which say who holds each Stream key and what it
//! comes after (ADR-0041 §Decision 4), 0070, which counts how often one was asked for
//! (ADR-0088), and the restore that reads a file from
//! before them as they would.

use super::{fixture_dir, fixture_key, fixture_name, open_migrated, row_count};
use crate::backup::replaced::{ReplacedRevocation, ReplacedVault};
use crate::db::Db;

/// Migration 0068 (#1558) over a real v64 vault: what the two older tables said
/// of each key is in the new one, and they keep what they had.
#[test]
fn a_v64_vaults_key_holders_are_carried_by_0068() {
    let (_dir, db) = open_migrated(&fixture_name(64));
    let kept = |table| row_count(&db, table);
    assert_eq!(
        (kept("stream_key_senders"), kept("key_envelope_recipients")),
        (1, 1)
    );
    // The one recipient in the fixture is the vault's own device, which is left
    // out.
    let proofs: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM stream_key_holders h JOIN stream_key_senders s
               ON s.stream_id = h.stream_id AND s.epoch = h.epoch AND s.key_id = h.key_id
              AND s.sender_device_id = h.holder_device_id
             WHERE h.named_by = h.holder_device_id",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!((proofs, kept("stream_key_holders")), (1, 1));
}

/// Each device an epoch was sealed to becomes a holder of every key held at that
/// epoch, named by nobody, and this device of none.
#[test]
fn an_epochs_recipients_become_holders_of_its_keys_in_0068() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE local_identity (device_id BLOB);
         CREATE TABLE stream_keys (stream_id BLOB, epoch INTEGER, key_id BLOB);
         CREATE TABLE stream_key_senders
             (stream_id BLOB, epoch INTEGER, key_id BLOB, sender_device_id BLOB);
         CREATE TABLE key_envelope_recipients (stream_id BLOB, epoch INTEGER, recipient BLOB);
         INSERT INTO local_identity VALUES (x'0a');
         INSERT INTO stream_keys VALUES (x'01', 1, x'11'), (x'01', 2, x'21'), (x'01', 2, x'22');
         INSERT INTO stream_key_senders VALUES (x'01', 2, x'21', x'0b');
         INSERT INTO key_envelope_recipients VALUES
             (x'01', 2, x'0b'), (x'01', 2, x'0c'), (x'01', 2, x'0a'), (x'01', 3, x'0c');",
    )
    .unwrap();
    conn.execute_batch(include_str!("../../migrations/0068_stream_key_holders.sql"))
        .unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT epoch || ':' || hex(key_id) || ':' || hex(holder_device_id) || ':'
                 || hex(named_by) FROM stream_key_holders ORDER BY 1",
        )
        .unwrap();
    let rows: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(
        rows,
        ["2:21:0B:", "2:21:0B:0B", "2:21:0C:", "2:22:0B:", "2:22:0C:"]
    );
}

/// Stream, epoch, key id, holder, and who named it.
type Statement = (Vec<u8>, u32, Vec<u8>, Vec<u8>, Vec<u8>);

/// A restore that replaced a file from before 0068 takes from it who holds each
/// key as the migration would have, this device left out (D3): its own row would
/// make a planted key count as the account's.
#[test]
fn a_replaced_file_from_before_0068_names_the_holders_the_migration_does() {
    let name = fixture_name(64);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(&name);
    std::fs::copy(fixture_dir().join(&name), &path).unwrap();
    // The fixture says who sent a key and does not hold it. Here it does, and
    // the key was sealed to a retired device as well as to this one.
    let older = rusqlite::Connection::open(&path).unwrap();
    Db::apply_sqlcipher_key(&older, &fixture_key()).unwrap();
    older
        .execute_batch(
            "INSERT INTO stream_keys (stream_id, epoch, key_id, wrapped, source, created_at_ms)
             SELECT stream_id, epoch, key_id, zeroblob(8), 'envelope', 1 FROM stream_key_senders;
             INSERT INTO key_envelope_recipients (stream_id, epoch, recipient, recorded_at_ms)
             SELECT stream_id, epoch, x'f7f7f7f7f7f7f7f7f7f7f7f7f7f7f7f7', 1
             FROM stream_key_senders;",
        )
        .unwrap();
    drop(older);
    let replaced = ReplacedVault::open(&path, &fixture_key()).unwrap();
    let mut read = Vec::new();
    replaced
        .for_each_stream_key(|key| {
            for (holder, named_by) in key.holders {
                read.push((
                    key.stream_id.to_vec(),
                    key.epoch,
                    key.key_id.clone(),
                    holder,
                    named_by,
                ));
            }
        })
        .unwrap();
    drop(replaced);
    read.sort();
    assert_eq!(read.len(), 2, "the sender and the retired device");

    let db = Db::open(&path, &fixture_key()).unwrap();
    let mut stmt = db
        .conn()
        .prepare(
            "SELECT stream_id, epoch, key_id, holder_device_id, named_by
             FROM stream_key_holders ORDER BY 1, 2, 3, 4, 5",
        )
        .unwrap();
    let migrated: Vec<Statement> = stmt
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(read, migrated);
}

/// Migration 0069 (#1600) over a real v68 vault: nothing is known of what its keys
/// come after, and who holds them is as it was.
#[test]
fn a_v68_vaults_keys_come_after_nothing_known() {
    let (_dir, db) = open_migrated(&fixture_name(68));
    for table in ["stream_key_revocations", "stream_key_identities"] {
        assert_eq!(row_count(&db, table), 0);
    }
    assert_eq!(row_count(&db, "stream_key_statements_read"), 0);
    assert_eq!(row_count(&db, "stream_key_holders"), 1);
    assert_eq!(row_count(&db, "stream_key_origins"), 1);
}

/// A restore takes what each key comes after from the file it replaced, and
/// nothing from one before 0069.
#[test]
fn a_replaced_file_gives_what_its_keys_come_after() {
    let name = fixture_name(68);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(&name);
    std::fs::copy(fixture_dir().join(&name), &path).unwrap();
    let add_a_key = "INSERT INTO stream_keys
             (stream_id, epoch, key_id, wrapped, source, created_at_ms)
         SELECT stream_id, epoch, key_id, zeroblob(8), 'envelope', 1 FROM stream_key_origins;";
    let older = rusqlite::Connection::open(&path).unwrap();
    Db::apply_sqlcipher_key(&older, &fixture_key()).unwrap();
    older.execute_batch(add_a_key).unwrap();
    drop(older);
    let read = || {
        let (mut read, mut identities) = (Vec::new(), Vec::new());
        let replaced = ReplacedVault::open(&path, &fixture_key()).unwrap();
        replaced
            .for_each_stream_key(|key| {
                read.extend(key.revocations);
                identities.extend(key.identities);
            })
            .unwrap();
        (read, identities)
    };
    assert_eq!(read(), (vec![], vec![]));

    let db = Db::open(&path, &fixture_key()).unwrap();
    db.conn()
        .execute_batch(
            "INSERT INTO stream_key_revocations
             SELECT stream_id, epoch, key_id, x'01', x'02', x'03', 1, 4, 5
             FROM stream_key_origins;
             INSERT INTO stream_key_identities
             SELECT stream_id, epoch, key_id, x'01', x'06' FROM stream_key_origins;",
        )
        .unwrap();
    drop(db);
    let row = ReplacedRevocation {
        named_by: vec![1],
        device_id: vec![2],
        revoked_by: vec![3],
        op_hlc: (4, 5),
        by_identity: true,
    };
    assert_eq!(read(), (vec![row], vec![(vec![1], vec![6])]));
}

/// Migration 0070 (#1622) over a real v69 vault: nothing was asked for, and what is
/// known of its keys is as it was.
#[test]
fn a_v69_vault_has_asked_for_no_key() {
    let (_dir, db) = open_migrated(&fixture_name(69));
    assert_eq!(row_count(&db, "key_requests"), 0);
    assert_eq!(row_count(&db, "stream_key_holders"), 1);
    assert_eq!(row_count(&db, "stream_key_revocations"), 1);
    assert_eq!(row_count(&db, "stream_key_identities"), 1);
}

/// Migration 0071 (#1642) over a real v70 vault: no choice between replacements is
/// stored, no device counts as paired here, and the replacements are as they were.
#[test]
fn a_v70_vault_has_chosen_no_replacement() {
    let (_dir, db) = open_migrated(&fixture_name(70));
    assert_eq!(row_count(&db, "identity_choices"), 0);
    assert_eq!(row_count(&db, "paired_here"), 0);
    assert_eq!(row_count(&db, "identity_transitions"), 1);
}

/// Migration 0072 (#1652) over a real v71 vault: nothing counts as shown, and the choice
/// is as it was.
#[test]
fn a_v71_vault_was_shown_no_removal() {
    let (_dir, db) = open_migrated(&fixture_name(71));
    assert_eq!(row_count(&db, "identity_removals_shown"), 0);
    assert_eq!(row_count(&db, "identity_choices"), 1);
    assert_eq!(row_count(&db, "paired_here"), 1);
}
