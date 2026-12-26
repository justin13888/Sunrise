use super::*;
use crate::commands::Command;
use crate::test_support::{
    a_file_of, a_task, dropped, open_stepped, open_vault, rate_limited, BlobRelay,
};

fn server(code: ErrorCode) -> TransportError {
    TransportError::Server {
        code: code.as_str(),
        message: String::new(),
        retry_after: None,
    }
}

/// The row's `attempts`, or `None` once it is gone.
fn attempts(core: &Core, blob_id: &[u8; 16]) -> Option<i64> {
    use rusqlite::OptionalExtension;
    core.db()
        .conn()
        .query_row(
            "SELECT attempts FROM blob_uploads WHERE blob_id = ?",
            params![&blob_id[..]],
            |r| r.get(0),
        )
        .optional()
        .unwrap()
}

/// Attaching a file queues its blob, and the queued row carries everything
/// `init` and `finalize` need — so a driver that picks it up needs no
/// second lookup and no access to the attachment row.
#[tokio::test]
async fn attaching_a_file_queues_its_bytes_for_upload() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_vault(dir.path()).await;
    let task = a_task(&core).await;
    let att = core
        .attach_file(task, "form.pdf".into(), "application/pdf".into(), b"hello")
        .await
        .expect("attach");

    let queued = core.pending_blob_uploads().expect("read the queue");
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].blob_id, att.blob_id);
    assert_eq!(queued[0].chunk_count, att.chunk_count);
    assert_eq!(queued[0].ciphertext_hash, att.ciphertext_hash);
    assert!(
        queued[0].upload_id.is_none(),
        "nothing has been reserved until a session runs"
    );
}

/// The idempotency the relay's `pending_store` depends on. A reserved
/// upload id survives every failure, so a retry re-`PUT`s into the same
/// pending directory instead of asking for a second one.
#[tokio::test]
async fn a_retry_keeps_the_upload_id_it_already_reserved() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_vault(dir.path()).await;
    let task = a_task(&core).await;
    let att = core
        .attach_file(task, "form.pdf".into(), "application/pdf".into(), b"hello")
        .await
        .expect("attach");

    core.record_blob_upload_id(&att.blob_id, "up_0123456789abcdef0123456789abcdef")
        .expect("reserve");
    for n in 1..=3 {
        let attempts = core
            .note_blob_upload_attempt(&att.blob_id, &server(ErrorCode::ValidationField), false)
            .expect("count a refusal");
        assert_eq!(attempts, n);
        make_due(&core);
        let queued = core.pending_blob_uploads().expect("read the queue");
        assert_eq!(
            queued[0].upload_id.as_deref(),
            Some("up_0123456789abcdef0123456789abcdef"),
            "a refused attempt must not cost a second pending directory"
        );
    }

    // ...and the one refusal that does release it.
    core.forget_blob_upload_id(&att.blob_id).expect("release");
    assert!(core.pending_blob_uploads().expect("read")[0]
        .upload_id
        .is_none());
}

/// Backdate every last attempt past the longest delay.
fn make_due(core: &Core) {
    core.db()
        .conn()
        .execute(
            "UPDATE blob_uploads SET last_attempt_ms = last_attempt_ms - ?",
            [UPLOAD_RETRY_MAX_DELAY_MS],
        )
        .expect("backdate");
}

/// However often the relay refuses an upload, it is offered again once its
/// delay has passed and not before, and only a commit takes it off the
/// queue.
#[tokio::test]
async fn the_queue_never_stops_offering_an_upload_the_relay_keeps_refusing() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_vault(dir.path()).await;
    let task = a_task(&core).await;
    let att = core
        .attach_file(task, "form.pdf".into(), "application/pdf".into(), b"hello")
        .await
        .expect("attach");

    for _ in 0..40 {
        core.note_blob_upload_attempt(&att.blob_id, &server(ErrorCode::ValidationField), false)
            .expect("count a refusal");
        assert!(
            core.pending_blob_uploads().expect("read").is_empty(),
            "an upload waiting out its delay must not take a slot in every drain"
        );
        assert!(core.attachment_upload_pending(&att).expect("read"));
        make_due(&core);
        assert_eq!(core.pending_blob_uploads().expect("read").len(), 1);
    }

    core.clear_blob_upload(&att.blob_id).expect("commit");
    assert!(core.pending_blob_uploads().expect("read").is_empty());
    assert!(!core.attachment_upload_pending(&att).expect("read"));
}

/// Only a refusal of the upload itself climbs to the hourly schedule.
#[test]
fn only_a_refusal_of_the_upload_counts_as_one() {
    for code in [
        ErrorCode::SyncOpInvalid,
        ErrorCode::ValidationField,
        ErrorCode::ValidationPayloadTooLarge,
    ] {
        assert!(refuses_the_upload(&server(code)), "{code:?}");
    }
    for code in [
        ErrorCode::RateLimited,
        ErrorCode::RelayStorageUnavailable,
        ErrorCode::FatalInternal,
        ErrorCode::AuthTokenExpired,
        ErrorCode::AuthTokenInvalid,
        ErrorCode::AuthDeviceSigInvalid,
        ErrorCode::AuthDeviceRevoked,
    ] {
        assert!(!refuses_the_upload(&server(code)), "{code:?}");
    }
    assert!(!refuses_the_upload(&TransportError::Unavailable(
        String::new()
    )));
}

/// A queued row whose `blob_id` is 15 bytes is a corrupt row. It is not
/// padded into a 16-byte id and offered for upload; it is marked corrupt,
/// stays in the table, and the well-formed row beside it is
/// still offered.
#[tokio::test]
async fn a_queued_upload_with_a_short_blob_id_is_not_offered() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_vault(dir.path()).await;
    let task = a_task(&core).await;
    let att = core
        .attach_file(task, "form.pdf".into(), "application/pdf".into(), b"hello")
        .await
        .expect("attach");
    let short = [0xabu8; 15];
    core.db()
        .conn()
        .execute(
            "INSERT INTO blob_uploads
             (blob_id, stream_id, chunk_count, size_bytes, ciphertext_hash, created_at_ms)
             VALUES (?, ?, 1, 5, ?, 0)",
            rusqlite::params![&short[..], &[0u8; 16][..], &[0u8; 32][..]],
        )
        .expect("plant a corrupt row");

    let queued = core.pending_blob_uploads().expect("read the queue");
    assert_eq!(queued.len(), 1, "only the well-formed row: {queued:?}");
    assert_eq!(queued[0].blob_id, att.blob_id);

    let attempts: i64 = core
        .db()
        .conn()
        .query_row(
            "SELECT attempts FROM blob_uploads WHERE blob_id = ?",
            rusqlite::params![&short[..]],
            |r| r.get(0),
        )
        .expect("the corrupt row stays in the table");
    assert_eq!(attempts, i64::from(UPLOAD_ROW_CORRUPT));
}

/// The same for the other two fixed-width columns: a short `stream_id` or
/// a long `ciphertext_hash` is refused, not padded or truncated.
#[tokio::test]
async fn a_queued_upload_with_a_wrong_width_stream_or_hash_is_not_offered() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_vault(dir.path()).await;
    for (blob_id, stream_id, hash) in [
        ([1u8; 16], vec![0u8; 15], vec![0u8; 32]),
        ([2u8; 16], vec![0u8; 16], vec![0u8; 33]),
    ] {
        core.db()
            .conn()
            .execute(
                "INSERT INTO blob_uploads
                 (blob_id, stream_id, chunk_count, size_bytes, ciphertext_hash, created_at_ms)
                 VALUES (?, ?, 1, 5, ?, 0)",
                rusqlite::params![&blob_id[..], stream_id, hash],
            )
            .expect("plant a corrupt row");
    }
    assert!(core.pending_blob_uploads().expect("read").is_empty());
}

/// The marker of a corrupt row is a count no refusal reaches, so an upload
/// refused any number of times is still offered.
#[tokio::test]
async fn no_number_of_refusals_reads_as_a_corrupt_row() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_vault(dir.path()).await;
    let task = a_task(&core).await;
    let att = core
        .attach_file(task, "form.pdf".into(), "application/pdf".into(), b"hello")
        .await
        .unwrap();
    core.db()
        .conn()
        .execute(
            "UPDATE blob_uploads SET attempts = ?",
            [i64::from(UPLOAD_ROW_CORRUPT) - 2],
        )
        .unwrap();
    for _ in 0..3 {
        let n = core
            .note_blob_upload_attempt(&att.blob_id, &server(ErrorCode::ValidationField), false)
            .unwrap();
        assert_eq!(n, UPLOAD_ROW_CORRUPT - 1);
        make_due(&core);
        assert_eq!(core.pending_blob_uploads().unwrap().len(), 1);
    }
}

/// Only the rate limit is waited out inside an attempt. A relay that is
/// failing and names a wait ends the attempt: its schedule is the row's.
#[tokio::test(start_paused = true)]
async fn only_a_rate_limit_is_waited_out_inside_an_attempt() {
    let mut relay = BlobRelay::default();
    relay
        .uploads
        .insert("up".into(), (1, std::collections::BTreeMap::default()));
    relay.refuse_put = Some(Box::new(|_| {
        Some(TransportError::Server {
            code: ErrorCode::RelayStorageUnavailable.as_str(),
            message: String::new(),
            retry_after: Some(Duration::from_secs(1)),
        })
    }));
    let started = tokio::time::Instant::now();
    let mut patience = RATE_LIMIT_WAIT_TOTAL;
    put_chunk_within_budget(&mut relay, "up", 0, b"x", &mut patience)
        .await
        .unwrap_err();
    assert_eq!(relay.puts, [0]);
    assert_eq!(started.elapsed(), Duration::ZERO);

    let mut limited = 2;
    relay.puts.clear();
    relay.refuse_put = Some(Box::new(move |_| {
        (limited > 0).then(|| {
            limited -= 1;
            rate_limited(7)
        })
    }));
    put_chunk_within_budget(&mut relay, "up", 0, b"x", &mut patience)
        .await
        .unwrap();
    assert_eq!(relay.puts, [0, 0, 0]);
    assert_eq!(started.elapsed(), Duration::from_secs(14));
    assert_eq!(patience + Duration::from_secs(14), RATE_LIMIT_WAIT_TOTAL);
}

/// A link that drops in the middle of a file costs the chunk it dropped on.
/// The next attempt sends what the relay does not hold, under the same id.
#[tokio::test]
async fn an_interrupted_upload_goes_on_from_the_chunks_the_relay_holds() {
    let dir = tempfile::tempdir().unwrap();
    let (core, clock) = open_stepped(dir.path()).await;
    let task = a_task(&core).await;
    let att = core
        .attach_file(
            task,
            "film.mov".into(),
            "video/quicktime".into(),
            &a_file_of(5),
        )
        .await
        .unwrap();
    let mut relay = BlobRelay {
        refuse_put: Some(Box::new(|idx| (idx == 3).then(dropped))),
        ..BlobRelay::default()
    };
    upload_queued_blobs(&core, &mut relay).await.unwrap();
    assert_eq!(relay.puts, [0, 1, 2, 3]);
    assert_eq!(attempts(&core, &att.blob_id), Some(1));

    clock.advance(10_000);
    relay.puts.clear();
    relay.refuse_put = None;
    upload_queued_blobs(&core, &mut relay).await.unwrap();
    assert_eq!(relay.puts, [3, 4]);
    assert_eq!(relay.inits, 1);
    assert_eq!(attempts(&core, &att.blob_id), None);
    assert_eq!(relay.blobs[&att.relay_blob_id().unwrap()].len(), 5);
    assert!(core.attachment_transfers().is_empty());
}

/// A relay whose budget for a minute is a fifth of the file still gets all of
/// it: each attempt leaves what it could send, and one that sent anything does
/// not make the next wait longer.
#[tokio::test(start_paused = true)]
async fn a_budget_far_below_the_file_lets_it_through_in_pieces() {
    let dir = tempfile::tempdir().unwrap();
    let (core, clock) = open_stepped(dir.path()).await;
    let task = a_task(&core).await;
    let att = core
        .attach_file(
            task,
            "film.mov".into(),
            "video/quicktime".into(),
            &a_file_of(5),
        )
        .await
        .unwrap();
    let mut spent = false;
    let mut relay = BlobRelay {
        // One chunk, then a wait longer than an attempt has.
        refuse_put: Some(Box::new(move |_| {
            spent = !spent;
            (!spent).then(|| rate_limited(120))
        })),
        ..BlobRelay::default()
    };
    for left in (0..5).rev() {
        upload_queued_blobs(&core, &mut relay).await.unwrap();
        clock.advance(10_000);
        if left > 0 {
            assert_eq!(attempts(&core, &att.blob_id), Some(1));
            assert_eq!(
                core.attachment_upload_hold(&att).unwrap(),
                Some(UploadHold::RelayLimit)
            );
        }
    }
    assert_eq!(attempts(&core, &att.blob_id), None);
    assert_eq!(core.attachment_upload_hold(&att).unwrap(), None);
    assert_eq!(relay.inits, 1);
}

/// What the relay said last is what a client shows, and a link that dropped
/// is not something it said.
#[tokio::test]
async fn the_hold_says_what_the_relay_said_last() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_vault(dir.path()).await;
    let task = a_task(&core).await;
    let att = core
        .attach_file(task, "form.pdf".into(), "application/pdf".into(), b"hello")
        .await
        .unwrap();
    assert_eq!(core.attachment_upload_hold(&att).unwrap(), None);
    for (error, hold) in [
        (
            server(ErrorCode::ValidationPayloadTooLarge),
            Some(UploadHold::Refused),
        ),
        (rate_limited(1), Some(UploadHold::RelayLimit)),
        (server(ErrorCode::RelayStorageUnavailable), None),
        (dropped(), None),
    ] {
        core.note_blob_upload_attempt(&att.blob_id, &error, false)
            .unwrap();
        assert_eq!(core.attachment_upload_hold(&att).unwrap(), hold, "{error}");
    }
}

/// The commit went through and its answer was lost: the next attempt finds
/// the blob there and sends nothing.
#[tokio::test]
async fn an_upload_whose_commit_was_not_heard_is_not_sent_again() {
    let dir = tempfile::tempdir().unwrap();
    let (core, clock) = open_stepped(dir.path()).await;
    let task = a_task(&core).await;
    let att = core
        .attach_file(task, "form.pdf".into(), "application/pdf".into(), b"hello")
        .await
        .unwrap();
    let mut relay = BlobRelay {
        lose_commit: true,
        ..BlobRelay::default()
    };
    upload_queued_blobs(&core, &mut relay).await.unwrap();
    assert!(core.attachment_upload_pending(&att).unwrap());
    clock.advance(10_000);
    upload_queued_blobs(&core, &mut relay).await.unwrap();
    assert!(!core.attachment_upload_pending(&att).unwrap());
    assert_eq!((relay.puts.len(), relay.inits), (1, 1));
}

/// An upload the relay swept before it was finished starts over under a new
/// id, in the attempt that finds that out.
#[tokio::test]
async fn an_upload_the_relay_swept_starts_over() {
    let dir = tempfile::tempdir().unwrap();
    let (core, clock) = open_stepped(dir.path()).await;
    let task = a_task(&core).await;
    let att = core
        .attach_file(
            task,
            "film.mov".into(),
            "video/quicktime".into(),
            &a_file_of(2),
        )
        .await
        .unwrap();
    let mut relay = BlobRelay {
        refuse_put: Some(Box::new(|idx| (idx == 1).then(dropped))),
        ..BlobRelay::default()
    };
    upload_queued_blobs(&core, &mut relay).await.unwrap();
    relay.uploads.clear();
    relay.refuse_put = None;
    relay.puts.clear();
    clock.advance(10_000);
    upload_queued_blobs(&core, &mut relay).await.unwrap();
    assert_eq!((relay.puts, relay.inits), (vec![0, 1], 2));
    assert!(!core.attachment_upload_pending(&att).unwrap());
}

/// Removing a file whose upload is queued means nothing is sent, and undoing
/// that sends it after all.
#[tokio::test]
async fn a_removed_file_is_not_uploaded_until_it_is_restored() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_vault(dir.path()).await;
    let task = a_task(&core).await;
    let att = core
        .attach_file(task, "form.pdf".into(), "application/pdf".into(), b"hello")
        .await
        .unwrap();
    core.submit(Command::DeleteTask(task)).await.unwrap();
    let mut relay = BlobRelay::default();
    assert_eq!(upload_queued_blobs(&core, &mut relay).await, Ok(false));
    assert!(!core.uploads_waiting().unwrap());
    assert_eq!((relay.inits, relay.puts.len()), (0, 0));

    core.submit(Command::Restore(task)).await.unwrap();
    upload_queued_blobs(&core, &mut relay).await.unwrap();
    assert!(relay.blobs.contains_key(&att.relay_blob_id().unwrap()));
}

/// Removing it while its chunks are on their way stops at the next one.
#[tokio::test]
async fn removing_a_file_stops_the_upload_under_way() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_vault(dir.path()).await;
    let task = a_task(&core).await;
    let att = core
        .attach_file(
            task,
            "film.mov".into(),
            "video/quicktime".into(),
            &a_file_of(4),
        )
        .await
        .unwrap();
    let removing = core.clone();
    let mut relay = BlobRelay {
        refuse_put: Some(Box::new(move |idx| {
            if idx == 1 {
                removing
                    .db()
                    .conn()
                    .execute("UPDATE attachments SET deleted = 1", [])
                    .unwrap();
            }
            None
        })),
        ..BlobRelay::default()
    };
    upload_queued_blobs(&core, &mut relay).await.unwrap();
    assert_eq!(relay.puts, [0, 1]);
    assert!(relay.blobs.is_empty());
    assert_eq!(
        attempts(&core, &att.blob_id),
        Some(0),
        "stopping is not a failure"
    );
}

/// A chunk the relay holds and damaged: its hash is refused at the end, and an
/// attempt that went on trusting it would be refused for ever.
#[tokio::test]
async fn an_upload_whose_chunk_was_damaged_at_the_relay_is_sent_whole_again() {
    let dir = tempfile::tempdir().unwrap();
    let (core, clock) = open_stepped(dir.path()).await;
    let task = a_task(&core).await;
    let att = core
        .attach_file(
            task,
            "form.pdf".into(),
            "application/pdf".into(),
            &a_file_of(3),
        )
        .await
        .unwrap();
    let mut relay = BlobRelay {
        refuse_put: Some(Box::new(|idx| (idx == 2).then(dropped))),
        ..BlobRelay::default()
    };
    upload_queued_blobs(&core, &mut relay).await.unwrap();
    relay.refuse_put = None;
    for (_, held) in relay.uploads.values_mut() {
        held.get_mut(&0).expect("the first chunk arrived")[0] ^= 1;
    }
    for _ in 0..2 {
        clock.advance(u64::try_from(UPLOAD_RETRY_MAX_DELAY_MS).unwrap());
        upload_queued_blobs(&core, &mut relay).await.unwrap();
    }
    assert!(relay.blobs.contains_key(&att.relay_blob_id().unwrap()));
    assert_eq!(attempts(&core, &att.blob_id), None);
}
