use super::*;

fn key() -> VaultRootKey {
    VaultRootKey::from_bytes([0xab; 32])
}

/// 2026-12-15T10:30:00Z.
const NOW_MS: u64 = 1_797_330_600_000;

fn stamp_at(now_ms: u64) -> MigrationStamp<'static> {
    MigrationStamp {
        commit: "abc1234",
        now_ms,
    }
}

fn add_stream(db: &Db, id: u8, name: &str) {
    db.conn()
        .execute(
            "INSERT INTO streams
             (stream_id, head_root, last_op_seq, name, created_at_ms, updated_at_ms)
             VALUES (?1, X'00', 0, ?2, 0, 0)",
            rusqlite::params![vec![id], name],
        )
        .unwrap();
}

fn stream_names(db: &Db) -> Vec<String> {
    let mut stmt = db
        .conn()
        .prepare("SELECT name FROM streams ORDER BY name")
        .unwrap();
    let names = stmt
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<String>>>()
        .unwrap();
    names
}

/// A current vault at `dir/vault.db` holding two streams.
fn vault(dir: &Path) -> (PathBuf, Db) {
    let path = dir.join("vault.db");
    let db = Db::open(&path, &key()).unwrap();
    add_stream(&db, 1, "Errands");
    add_stream(&db, 2, "Work");
    (path, db)
}

#[test]
fn ids_name_the_utc_time_the_version_and_the_kind() {
    let dir = tempfile::tempdir().unwrap();
    let (_, db) = vault(dir.path());
    let snap = db
        .create_snapshot(SnapshotKind::Daily, stamp_at(NOW_MS))
        .unwrap();
    assert_eq!(snap.id, format!("20261215T103000Z-v{STORAGE_V}-daily"));
    assert_eq!(snap.meta.created_at, "2026-12-15T10:30:00Z");
    assert_eq!(snap.meta.build_commit, "abc1234");
    assert_eq!(snap.meta.storage_v, u32::from(STORAGE_V));
    // A second in the same second gets its own id.
    let again = db
        .create_snapshot(SnapshotKind::Daily, stamp_at(NOW_MS))
        .unwrap();
    assert_eq!(again.id, format!("{}-2", snap.id));
}

/// A snapshot reads back what the vault held when it was taken, and the
/// vault moves on without it.
#[test]
fn a_snapshot_round_trips_and_answers_as_the_vault_did() {
    let dir = tempfile::tempdir().unwrap();
    let (path, db) = vault(dir.path());
    let snap = db
        .create_snapshot(SnapshotKind::Manual, stamp_at(NOW_MS))
        .unwrap();
    let live_then = stream_names(&db);
    add_stream(&db, 3, "Added after");

    let listed = Db::list_snapshots(&path);
    assert_eq!(listed, std::slice::from_ref(&snap));
    assert_eq!(
        snap.path,
        dir.path().join("snapshots").join(format!("{}.db", snap.id))
    );
    let bytes = fs::read(&snap.path).unwrap();
    assert!(!bytes.starts_with(b"SQLite format 3\0"), "encrypted");
    assert_eq!(snap.meta.size, bytes.len() as u64);
    assert_eq!(snap.meta.sha256, hex(&Sha256::digest(&bytes)));

    let ro = Db::open_read_only(&snap.path, &key()).unwrap();
    assert_eq!(stream_names(&ro), live_then);
    assert_ne!(stream_names(&ro), stream_names(&db));
}

/// Read-only means it: a write is refused, and the file's bytes and mtime
/// are what they were, with nothing written beside it.
#[test]
fn open_read_only_refuses_writes_and_leaves_the_file_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let (_, db) = vault(dir.path());
    let snap = db
        .create_snapshot(SnapshotKind::Manual, stamp_at(NOW_MS))
        .unwrap();
    drop(db);
    let before = fs::read(&snap.path).unwrap();
    let mtime = fs::metadata(&snap.path).unwrap().modified().unwrap();
    let names_before = names_in(&snap.path.parent().unwrap().to_path_buf());

    let mut ro = Db::open_read_only(&snap.path, &key()).unwrap();
    assert_eq!(stream_names(&ro).len(), 2);
    let wrote = ro.write_temp_copy(|_| -> Result<(), DbError> { panic!("it has no copy") });
    assert_eq!(wrote.unwrap(), None);
    let err = ro
        .conn()
        .execute(
            "INSERT INTO streams
             (stream_id, head_root, last_op_seq, name, created_at_ms, updated_at_ms)
             VALUES (X'09', X'00', 0, 'nope', 0, 0)",
            [],
        )
        .unwrap_err();
    assert!(
        err.to_string().contains("readonly") || err.to_string().contains("read-only"),
        "{err}"
    );
    drop(ro);

    assert_eq!(fs::read(&snap.path).unwrap(), before);
    assert_eq!(fs::metadata(&snap.path).unwrap().modified().unwrap(), mtime);
    assert_eq!(
        names_in(&snap.path.parent().unwrap().to_path_buf()),
        names_before
    );
}

fn names_in(dir: &PathBuf) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_sound_snapshot_verifies() {
    let dir = tempfile::tempdir().unwrap();
    let (_, db) = vault(dir.path());
    let snap = db
        .create_snapshot(SnapshotKind::Daily, stamp_at(NOW_MS))
        .unwrap();
    let v = Db::verify_snapshot(&snap.path, &key()).unwrap();
    assert!(v.is_ok(), "{:?}", v.problems);
    assert_eq!(v.sha256, snap.meta.sha256);
    assert_eq!(v.size, snap.meta.size);
}

/// A flipped byte in a page fails the page checks and the digest; another
/// key is unreadable, not damage.
#[test]
fn verify_flags_a_byte_flipped_copy() {
    let dir = tempfile::tempdir().unwrap();
    let (_, db) = vault(dir.path());
    for i in 0..400u32 {
        db.conn()
            .execute(
                "INSERT INTO streams
                 (stream_id, head_root, last_op_seq, name, created_at_ms, updated_at_ms)
                 VALUES (?, X'00', 0, 'a stream name long enough to fill pages', 0, 0)",
                rusqlite::params![(i + 100).to_be_bytes().to_vec()],
            )
            .unwrap();
    }
    let snap = db
        .create_snapshot(SnapshotKind::Daily, stamp_at(NOW_MS))
        .unwrap();
    // A page of the table just filled. One of the schema's would leave the file
    // unreadable instead.
    let page: usize = Db::open_read_only(&snap.path, &key())
        .unwrap()
        .conn()
        .query_row(
            "SELECT rootpage FROM sqlite_schema WHERE name = 'streams'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let mut bytes = fs::read(&snap.path).unwrap();
    let at = (page - 1) * 4096 + 100;
    bytes[at] ^= 0x01;
    fs::write(&snap.path, &bytes).unwrap();

    let v = Db::verify_snapshot(&snap.path, &key()).unwrap();
    assert!(!v.is_ok());
    assert!(
        v.problems
            .iter()
            .any(|p| matches!(p, SnapshotProblem::DamagedPages { .. })),
        "{:?}",
        v.problems
    );
    assert!(
        v.problems
            .iter()
            .any(|p| matches!(p, SnapshotProblem::DigestMismatch { .. })),
        "{:?}",
        v.problems
    );

    let other = Db::verify_snapshot(&snap.path, &VaultRootKey::from_bytes([0; 32])).unwrap();
    assert!(matches!(
        other.problems[0],
        SnapshotProblem::Unreadable { .. }
    ));
}

/// The pages are sound but the sidecar records another digest: only the
/// digest is reported.
#[test]
fn verify_flags_a_sha_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let (_, db) = vault(dir.path());
    let snap = db
        .create_snapshot(SnapshotKind::Daily, stamp_at(NOW_MS))
        .unwrap();
    let mut meta = snap.meta.clone();
    meta.sha256 = "0".repeat(64);
    fs::write(snap.sidecar_path(), serde_json::to_vec(&meta).unwrap()).unwrap();
    let v = Db::verify_snapshot(&snap.path, &key()).unwrap();
    assert_eq!(
        v.problems,
        [SnapshotProblem::DigestMismatch {
            expected: "0".repeat(64),
            actual: snap.meta.sha256.clone(),
        }]
    );

    fs::remove_file(snap.sidecar_path()).unwrap();
    let v = Db::verify_snapshot(&snap.path, &key()).unwrap();
    assert_eq!(v.problems, [SnapshotProblem::NoSidecar]);
}

/// A snapshot from an older build is read through a migrated copy; the
/// snapshot itself stays at its version, byte for byte.
#[test]
fn an_older_snapshot_opens_through_a_migrated_temporary_copy() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("old.db");
    let previous = u32::from(STORAGE_V) - 1;
    let db = Db::create_at_storage_v(&old, &key(), previous).unwrap();
    add_stream(&db, 1, "From before");
    db.conn()
        .execute_batch("PRAGMA journal_mode = DELETE;")
        .unwrap();
    drop(db);
    let before = fs::read(&old).unwrap();

    let mut ro = Db::open_read_only(&old, &key()).unwrap();
    assert_eq!(stream_names(&ro), ["From before"]);
    let v: u32 = ro
        .conn()
        .query_row("SELECT storage_v FROM schema_meta", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, u32::from(STORAGE_V));
    let temp = ro.temp_copy.as_ref().unwrap().0.clone();
    assert!(temp.exists());
    assert!(ro.conn().execute_batch("DELETE FROM streams").is_err());
    // The copy takes what the caller writes through this alone, and the
    // handle is read-only again after it, whether or not that worked.
    let wrote = ro.write_temp_copy(|db| {
        add_stream(db, 2, "Written later");
        Ok::<_, DbError>(7)
    });
    assert_eq!(wrote.unwrap(), Some(7));
    assert_eq!(stream_names(&ro).len(), 2);
    let failed: Result<Option<()>, DbError> =
        ro.write_temp_copy(|db| Ok(db.conn().execute_batch("no such statement")?));
    assert!(failed.is_err());
    assert!(ro.conn().execute_batch("DELETE FROM streams").is_err());
    drop(ro);
    assert!(!temp.exists(), "the temporary copy goes with the handle");
    assert_eq!(fs::read(&old).unwrap(), before);
}

#[test]
fn a_snapshot_from_a_newer_build_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (_, db) = vault(dir.path());
    let snap = db
        .create_snapshot(SnapshotKind::Daily, stamp_at(NOW_MS))
        .unwrap();
    drop(db);
    {
        let conn = Connection::open(&snap.path).unwrap();
        Db::apply_sqlcipher_key(&conn, &key()).unwrap();
        conn.execute("UPDATE schema_meta SET storage_v = storage_v + 1", [])
            .unwrap();
    }
    let err = Db::open_read_only(&snap.path, &key()).unwrap_err();
    assert!(matches!(err, DbError::StorageVTooNew { .. }), "{err:?}");
}

/// Every chunk the vault held is linked into the snapshot, and stays when
/// the vault's own copy is deleted.
#[test]
fn a_snapshot_keeps_its_attachment_chunks_after_blob_gc() {
    let dir = tempfile::tempdir().unwrap();
    let (_, db) = vault(dir.path());
    let store = crate::BlobStore::new(dir.path()).unwrap();
    let blob = [7u8; 16];
    store.put_chunk(&blob, 0, b"chunk zero").unwrap();
    store.put_chunk(&blob, 1, b"chunk one").unwrap();
    fs::write(dir.path().join("blobs").join("stray.bin.tmp"), b"half").unwrap();

    let snap = db
        .create_snapshot(SnapshotKind::Daily, stamp_at(NOW_MS))
        .unwrap();
    assert_eq!(snap.meta.blob_chunks, 2);
    store.delete_all(&blob).unwrap();
    // A later write of the same chunk replaces the name, not the bytes the
    // snapshot links.
    store.put_chunk(&blob, 0, b"rewritten").unwrap();

    let chunk = snap
        .blobs_dir()
        .join("07")
        .join("07070707070707070707070707070707");
    assert_eq!(fs::read(chunk.join("0.bin")).unwrap(), b"chunk zero");
    assert_eq!(fs::read(chunk.join("1.bin")).unwrap(), b"chunk one");
    assert!(!snap.blobs_dir().join("stray.bin.tmp").exists());
}

#[test]
fn a_snapshot_with_no_sidecar_is_not_listed() {
    let dir = tempfile::tempdir().unwrap();
    let (path, db) = vault(dir.path());
    let snap = db
        .create_snapshot(SnapshotKind::Daily, stamp_at(NOW_MS))
        .unwrap();
    fs::remove_file(snap.sidecar_path()).unwrap();
    assert!(Db::list_snapshots(&path).is_empty());
    assert!(matches!(
        Db::find_snapshot(&path, &snap.id),
        Err(DbError::NoSuchSnapshot { .. })
    ));
}

#[test]
fn a_vault_in_memory_has_no_snapshots() {
    let db = Db::open_memory(&key()).unwrap();
    assert!(matches!(
        db.create_snapshot(SnapshotKind::Manual, stamp_at(NOW_MS)),
        Err(DbError::Snapshot { .. })
    ));
}

/// Pruning deletes what retention drops, with its sidecar and chunks, and
/// leftovers with no sidecar; it keeps manual snapshots and touches nothing
/// outside `snapshots/`.
#[test]
fn pruning_deletes_only_inside_snapshots() {
    use retention::{RetentionPolicy, DAY_MS};
    let dir = tempfile::tempdir().unwrap();
    let (path, db) = vault(dir.path());
    crate::BlobStore::new(dir.path())
        .unwrap()
        .put_chunk(&[1; 16], 0, b"c")
        .unwrap();
    let mut daily = Vec::new();
    for day in 0..10u64 {
        daily.push(
            db.create_snapshot(SnapshotKind::Daily, stamp_at(NOW_MS + day * DAY_MS))
                .unwrap(),
        );
    }
    let manual = db
        .create_snapshot(SnapshotKind::Manual, stamp_at(NOW_MS - 400 * DAY_MS))
        .unwrap();
    let snaps = dir.path().join("snapshots");
    fs::write(snaps.join("half.db.tmp"), b"x").unwrap();
    fs::write(snaps.join("orphan.db"), b"x").unwrap();
    fs::create_dir(snaps.join("orphan.blobs")).unwrap();
    fs::write(dir.path().join("keep.db.tmp"), b"x").unwrap();

    let gone = Db::prune_snapshots(
        &path,
        NOW_MS + 9 * DAY_MS,
        &RetentionPolicy {
            daily: 3,
            weekly: 0,
            monthly: 0,
            pre_migration_ms: DAY_MS,
        },
    );
    assert_eq!(gone.len(), 7, "{gone:?}");
    let left: Vec<String> = Db::list_snapshots(&path)
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert_eq!(
        left,
        [
            daily[9].id.clone(),
            daily[8].id.clone(),
            daily[7].id.clone(),
            manual.id.clone()
        ]
    );
    assert!(!daily[0].path.exists() && !daily[0].blobs_dir().exists());
    assert!(daily[9].blobs_dir().exists());
    for leftover in ["half.db.tmp", "orphan.db", "orphan.blobs"] {
        assert!(!snaps.join(leftover).exists(), "{leftover}");
    }
    assert!(dir.path().join("keep.db.tmp").exists());
    assert!(path.exists());
}
