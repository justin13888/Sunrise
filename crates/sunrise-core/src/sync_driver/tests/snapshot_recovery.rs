//! A snapshot record is the blob its pin names (issue #604).

use super::*;

/// This vault's own inbox snapshot record, written by compacting
/// everything it holds.
async fn own_inbox_record(core: &Core) -> Vec<u8> {
    core.submit(Command::CreateTask(TaskDraft {
        title: "In the record".into(),
        ..Default::default()
    }))
    .await
    .unwrap();
    core.set_compaction_policy(crate::engine::CompactionPolicy {
        retention_ms: 0,
        known_device_window_ms: 1,
        snapshot_every_ms: 0,
    });
    core.compact_op_log().unwrap();
    core.stream_snapshot(sunrise_domain::INBOX_STREAM_BYTES)
        .unwrap()
        .expect("compaction wrote an inbox record")
}

fn serving(record: Vec<u8>, pinned_blob_id: Option<[u8; 16]>) -> ChannelTransport {
    let (mut t, _) = duplex();
    t.serves_snapshots = true;
    t.pinned = Some(record);
    t.pinned_blob_id = pinned_blob_id;
    t
}

/// A record whose bytes are not the blob the pin names is refused before
/// the engine sees it. The control serves the same record under its own
/// address, which reaches the engine and comes back `covered`.
#[tokio::test]
async fn a_snapshot_whose_bytes_are_not_the_pinned_blob_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_arc(dir.path()).await;
    let record = own_inbox_record(&core).await;
    let stream = sunrise_domain::INBOX_STREAM_BYTES;

    let mut honest = serving(record.clone(), None);
    assert_eq!(
        crate::snapshot_sync::recover(&core, &mut honest, stream).await,
        crate::snapshot_sync::Recovery::Failed("covered")
    );

    let mut wrong = crate::snapshot_sync::blob_id_of(&record);
    wrong[0] ^= 0x01;
    let mut mismatched = serving(record, Some(wrong));
    assert_eq!(
        crate::snapshot_sync::recover(&core, &mut mismatched, stream).await,
        crate::snapshot_sync::Recovery::Failed("rejected")
    );
}

/// `record` as a build whose `doc_state` this one does not know would write
/// it, or one whose record format it does not know.
fn newer_records(core: &Core, record: &[u8]) -> Vec<(&'static str, Vec<u8>)> {
    use ciborium::value::Value;
    let set = |top: &mut Vec<(Value, Value)>, name: &str, to: Value| {
        let slot = top.iter_mut().find(|(k, _)| k.as_text() == Some(name));
        slot.unwrap().1 = to;
    };
    let entity = Value::Map(vec![
        (Value::Text("id".into()), Value::Bytes(vec![7; 16])),
        (Value::Text("kind".into()), Value::Text("hologram".into())),
    ]);
    let mut format = record.to_vec();
    sunrise_cbor::magic::write_prefix(
        &mut format,
        sunrise_cbor::magic::MagicKind::Snapshot,
        crate::engine::SNAPSHOT_FORMAT_V + 1,
    );
    vec![
        ("record format", format),
        (
            "doc_state version",
            core.resealed_snapshot(record, |top| {
                set(top, "v", Value::Integer(99.into()));
            }),
        ),
        (
            "entity kind",
            core.resealed_snapshot(record, |top| {
                set(top, "entities", Value::Array(vec![entity]));
            }),
        ),
    ]
}

/// Another device of `writer`'s account, which holds none of its ops.
async fn behind(writer: &Core, dir: &Path) -> Core {
    let payload = writer
        .pair_device_in_process("behind".into(), "test".into(), [3; 32], [4; 32])
        .unwrap();
    Core::open(
        make_cfg(dir),
        crate::Unlock::DevicePaired {
            root: sunrise_crypto::keys::VaultRootKey::from_bytes(payload.vault_root),
            paired: Some(Box::new(payload)),
        },
    )
    .await
    .unwrap()
}

/// ADR-0083 §4: a record a newer build wrote is refused whole, its stream is
/// named in the status rather than reported as lost for good, and the next
/// session asks again. A gap no update fills is still told apart.
#[tokio::test]
async fn a_newer_builds_snapshot_names_the_stream_that_needs_an_update() {
    use crate::snapshot_sync::{recover_gaps, GapRecovery};
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let writer = open_arc(dw.path()).await;
    let stream = sunrise_domain::INBOX_STREAM_BYTES;
    let core = behind(&writer, dir.path()).await;
    let record = own_inbox_record(&writer).await;
    let shared = core.sync_shared();
    let status = || async {
        match core.query(crate::Query::SyncStatus).await.unwrap() {
            crate::QueryResult::SyncStatus(s) => s,
            other => panic!("{other:?}"),
        }
    };
    let (mut sends, mut subscribed) = (Vec::new(), HashSet::new());
    for (what, record) in newer_records(&writer, &record) {
        let mut transport = serving(record, None);
        let mut recovery = GapRecovery::default();
        for _ in 0..2 {
            recover_gaps(
                &core,
                shared,
                &mut transport,
                &mut vec![stream],
                &mut recovery,
                &mut sends,
                &mut subscribed,
            )
            .await;
            let s = status().await;
            assert_eq!(s.state, SyncState::Degraded, "{what}");
            assert!(!s.other_gaps, "{what}");
            assert_eq!(s.needs_update.len(), 1, "{what}");
            assert_eq!(s.needs_update[0].stream_id, stream, "{what}");
            assert_eq!(s.needs_update[0].granter_identity_id, None, "{what}");
        }
        shared.reset_replay();
        shared.set_state(SyncState::CatchingUp);
        assert!(status().await.needs_update.is_empty(), "{what}");
    }
    assert!(sends.is_empty(), "nothing was applied to subscribe from");

    // The control: sealed again unchanged, the record applies.
    let same = writer.resealed_snapshot(&record, |_| {});
    assert_eq!(
        crate::snapshot_sync::recover(&core, &mut serving(same, None), stream).await,
        crate::snapshot_sync::Recovery::Applied
    );

    // Another stream's gap that no record covers is not hidden by it.
    shared.mark_needs_update(stream, None);
    shared.mark_degraded();
    assert!(status().await.other_gaps);
}

/// A stream whose record was first deferred, here for its key, and is then
/// found to be a newer build's waits only for the update: `other_gaps` goes
/// back down once no other gap is open, though no record was applied. A
/// stream still deferred keeps it up, and so does a gap the relay named no
/// stream for.
#[tokio::test]
async fn a_deferred_stream_that_needs_an_update_is_not_reported_as_lost() {
    use crate::snapshot_sync::{recover_gaps, GapRecovery};
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let writer = open_arc(dw.path()).await;
    let core = behind(&writer, dir.path()).await;
    // Made after the pairing, so the other device holds no key of it.
    let made = writer
        .submit(Command::CreateStream(sunrise_domain::StreamDraft {
            name: "Later".into(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    writer
        .submit(Command::CreateTask(TaskDraft {
            title: "Not readable yet".into(),
            stream_id: Some(made),
            ..Default::default()
        }))
        .await
        .unwrap();
    let inbox = own_inbox_record(&writer).await;
    let sealed = writer.stream_snapshot(*made.bytes()).unwrap().unwrap();
    let (_, newer) = newer_records(&writer, &inbox).swap_remove(0);
    let shared = core.sync_shared();
    let (one, two) = (*made.bytes(), [0x2b; 16]);

    for unnamed in [false, true] {
        shared.reset_replay();
        shared.set_state(SyncState::CatchingUp);
        if unnamed {
            shared.mark_unnamed_gap();
        }
        let mut recovery = GapRecovery::default();
        let mut sends = Vec::new();
        // What the gaps found, and then `(needs_update, other_gaps)`.
        for (gaps, record, expected) in [
            (vec![one, two], &sealed, (0, true)),
            (vec![one], &newer, (1, true)),
            (vec![two], &newer, (2, unnamed)),
        ] {
            recover_gaps(
                &core,
                shared,
                &mut serving(record.clone(), None),
                &mut gaps.clone(),
                &mut recovery,
                &mut sends,
                &mut HashSet::new(),
            )
            .await;
            let (needs_update, other_gaps) = shared.gap_fields();
            assert_eq!((needs_update.len(), other_gaps), expected, "{gaps:?}");
            assert_eq!(shared.current_state(), SyncState::Degraded);
        }
        assert!(sends.is_empty(), "nothing was applied to subscribe from");
    }
}
