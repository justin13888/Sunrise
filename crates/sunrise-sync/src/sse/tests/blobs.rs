//! The attachment routes against the loopback relay: upload, commit and
//! fetch, their caps and deadlines, and their refusals.

use super::*;
use crate::transport::{BlobChunk, BlobRemoval, BlobRestored, RemovedBlob, RemovingOp};

/// The blob surface is bounded too — and by a deadline of its own.
///
/// The third of the three body reads. It is not on the handshake's footing
/// — a blob fetch is driven by a caller who can be told it failed — but it
/// had the same missing bound, and the shared read is what makes the three
/// move together instead of each being remembered separately.
///
/// What it does *not* share is the value. This case is the one that says
/// so, from both sides: the fetch is still running well past
/// [`super::BODY_IDLE_TIMEOUT`], so a mutant passing the document deadline
/// here returns far too early and turns it red; and the diagnostic names
/// the fifteen seconds it actually waited, so a mutant moving
/// [`super::BLOB_IDLE_TIMEOUT`] without moving the constant's own case has
/// nowhere to hide either. An upper bound alone would have left both
/// passing.
///
/// This is the most expensive case in the file — it spends
/// [`super::BLOB_IDLE_TIMEOUT`] of real wall clock, by construction, since
/// it reads a real socket, which paused time would not wait for — and it is the only
/// place the blob route's own patience is observable end to end. The
/// mechanism itself is pinned in milliseconds against `Scripted` in `body_bounds`.
///
/// The double's media type says JSON where a blob would say octets;
/// the bounded read never looks at it, and the stall is the subject.
#[tokio::test]
async fn a_stalled_blob_fetch_is_reported_rather_than_parking_the_caller() {
    let relay = relay::start(vec![relay::Canned::json_then_stall(
        200,
        "the first ciphertext",
    )])
    .await;
    let mut t = dial(&relay);

    let started = tokio::time::Instant::now();
    let err = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        t.blob_fetch_chunk(&[0x22; 16], 0, None),
    )
    .await
    .expect("the read is bounded by the client, not by this harness")
    .expect_err("the relay answered and then went quiet");

    assert!(
        matches!(&err, TransportError::Unavailable(m) if m.contains("stalled")),
        "a stalled fetch is reported, so the caller can retry it: {err}"
    );
    assert!(
        matches!(&err, TransportError::Unavailable(m) if m.contains("no data for 15s")),
        "and the deadline that ran is the blob route's own, named in the diagnostic \
             rather than inferred from the clock: {err}"
    );
    let elapsed = started.elapsed();
    // A lower bound only: the diagnostic names the fifteen seconds that ran,
    // and the harness timeout bounds the wait.
    assert!(
        elapsed >= std::time::Duration::from_secs(11),
        "it waited an attachment's worth of patience, not a document's: \
             {elapsed:?}"
    );
}

/// A chunk past the relay's own chunk ceiling is refused rather than held, and
/// one exactly at it is delivered whole: the bound that keeps a download's
/// memory at a chunk whatever the relay sends.
#[tokio::test]
async fn a_chunk_is_read_up_to_the_relays_ceiling_and_no_further() {
    let whole = vec![0xA5u8; super::MAX_CHUNK_BYTES];
    let over = vec![0xA5u8; super::MAX_CHUNK_BYTES + 1];
    let relay = relay::start(vec![
        relay::Canned::bytes(200, &whole),
        relay::Canned::bytes(200, &over),
    ])
    .await;
    let mut t = dial(&relay);

    assert_eq!(
        t.blob_fetch_chunk(&[0x33; 16], 0, None)
            .await
            .expect("served"),
        BlobChunk::Bytes(whole)
    );
    let err = t
        .blob_fetch_chunk(&[0x33; 16], 1, None)
        .await
        .expect_err("larger than any chunk the relay stores");
    assert!(matches!(err, TransportError::Unavailable(_)), "{err}");
}

/// A refused blob fetch is a document, and is capped like one.
///
/// The bounded read has the status in hand before it reads a byte, and the
/// bounds the route states describe the reply that route asked for. A
/// `404` is not that reply. Reading it with no bound of its own would let a
/// relay answer "no such blob" with a hundred megabytes and have this
/// client hold all of it, only to be told "not here, try later".
#[tokio::test]
async fn a_refused_blob_fetch_is_capped_as_a_document_not_as_an_attachment() {
    let oversized = format!(
        r#"{{"code":"SYNC_BLOB_NOT_FOUND","detail":"{}"}}"#,
        "x".repeat(FRAME_CAP)
    );
    assert!(
        oversized.len() > FRAME_CAP,
        "the refusal is past the event cap"
    );
    let relay = relay::start(vec![relay::Canned::json(404, &oversized)]).await;
    let mut t = dial(&relay);

    let err = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        t.blob_fetch_chunk(&[0x44; 16], 0, None),
    )
    .await
    .expect("a capped read returns")
    .expect_err("a refusal past the document cap is not read");

    assert!(
        matches!(&err, TransportError::Unavailable(_)),
        "the relay sent more than a problem document is allowed to be, which is the \
             relay's failure rather than a missing blob: {err}"
    );
}

/// And a refused blob fetch is waited for on the document deadline.
///
/// The deadline half of the same split, and the cheaper half to watch: the
/// document bound expires in two seconds where the attachment bound would
/// hold this caller for fifteen, and every transfer queued behind it.
///
/// The relay answers `503` rather than `404` so the refusal reaches
/// `refuse` rather than the deliberate-`404` arm above it; what is under
/// test is the read, and both arms are downstream of it.
#[tokio::test]
async fn a_stalled_blob_refusal_is_cut_off_on_the_document_deadline() {
    let relay = relay::start(vec![relay::Canned::json_then_stall(
        503,
        r#"{"code":"RELAY_STORAGE"#,
    )])
    .await;
    let mut t = dial(&relay);

    let started = tokio::time::Instant::now();
    let err = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        t.blob_fetch_chunk(&[0x55; 16], 0, None),
    )
    .await
    .expect("the read is bounded by the client, not by this harness")
    .expect_err("the relay refused and then went quiet");

    assert!(
        matches!(&err, TransportError::Unavailable(m) if m.contains("no data for 2s")),
        "a problem document is a document on this route as on every other, so it is \
             the two seconds that ran and not the attachment's fifteen: {err}"
    );
    let elapsed = started.elapsed();
    // A lower bound only: the diagnostic names the two seconds that ran,
    // and the harness timeout bounds the wait.
    assert!(
        elapsed >= std::time::Duration::from_millis(1_500),
        "and it came back on that deadline and not before it: {elapsed:?}"
    );
}

/// The whole attachment upload: an id from the relay, a signed chunk, and a
/// commit the caller can address the blob by.
#[tokio::test]
async fn a_blob_upload_signs_its_chunks_and_reads_back_the_commit() {
    let relay = relay::start(vec![
        relay::Canned::json(200, r#"{"upload_id":"up-1","chunk_urls":[]}"#),
        relay::Canned::empty(204),
        relay::Canned::json(
            200,
            &format!(
                r#"{{"blob_id":"blb_{}","size_bytes":9,"chunk_count":1}}"#,
                "0f".repeat(16)
            ),
        ),
    ])
    .await;
    let mut t = dial(&relay);

    let upload = t
        .blob_init(&[0xabu8; 16], 1, 9)
        .await
        .expect("an upload id");
    assert_eq!(upload, "up-1");
    t.blob_put_chunk(&upload, 0, b"sealed-chunk-bytes")
        .await
        .expect("the chunk lands");
    let commit = t
        .blob_finalize(&upload, &[0x22u8; 32], &[[0x33u8; 32]])
        .await
        .expect("a commit");
    assert_eq!(commit.blob_id, [0x0fu8; 16]);
    assert_eq!(commit.size_bytes, 9);
    assert_eq!(commit.chunk_count, 1);

    let seen = relay.seen();
    assert_eq!(seen[0].path, "/api/v1/blobs/init");
    assert_json_binding(&seen[0]);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&seen[0].body).expect("JSON")["chunk_count"],
        1
    );
    assert_eq!(seen[1].method, "PUT");
    assert_eq!(seen[1].path, "/api/v1/blobs/up-1/0");
    assert_eq!(seen[1].body, b"sealed-chunk-bytes");
    assert_byte_binding(&seen[1]);
    assert_eq!(
        seen[1].header("content-type"),
        Some("application/octet-stream"),
        "a chunk is opaque ciphertext, and says so"
    );
    assert_eq!(seen[2].path, "/api/v1/blobs/finalize");
    assert_json_binding(&seen[2]);
    assert_eq!(
        seen[2].header("content-type"),
        Some("application/json"),
        "a request with a JSON body advertises one"
    );
}

/// A chunk upload's *ack* is read under the event cap, not the blob cap.
///
/// The chunk upload and the blob fetch both carry bytes, and only one of them
/// receives content. The cap used to be chosen in the read they shared, and
/// the comment that chose it
/// named `blob_fetch` alone — so the reply to every chunk `PUT`, which is
/// an empty `204` or a short JSON document, was read under a hundred-
/// megabyte ceiling. A relay answering an upload with a hundred megabytes
/// made this client hold it, on the more frequently driven of the two
/// routes.
///
/// A body one byte past [`super::MAX_EVENT_BYTES`] is the cheapest thing
/// that tells the two constants apart on this route: under the blob cap it
/// is read and the upload succeeds, under the event cap it is refused. The
/// same byte, and the same reasoning, as the fetch route's case — pointed
/// the other way, because here the cap's *refusing* side is the one that
/// matters.
#[tokio::test]
async fn a_chunk_upload_ack_past_the_event_cap_is_refused_rather_than_held() {
    let oversized = format!(r#"{{"ok":"{}"}}"#, "x".repeat(FRAME_CAP));
    assert!(oversized.len() > FRAME_CAP, "the ack is past the event cap");
    let relay = relay::start(vec![relay::Canned::json(200, &oversized)]).await;
    let mut t = dial(&relay);

    let err = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        t.blob_put_chunk("up-1", 0, b"sealed-chunk-bytes"),
    )
    .await
    .expect("a capped read returns")
    .expect_err("the ack is past the cap this route reads under");

    assert!(
        matches!(&err, TransportError::Unavailable(_)),
        "the relay sent more than an ack is allowed to be, which is the relay's \
             failure: {err}"
    );

    let seen = relay.seen();
    assert_eq!(
        seen[0].method, "PUT",
        "and the route reached was the upload"
    );
    assert_eq!(seen[0].path, "/api/v1/blobs/up-1/0");
}

/// A chunk upload's ack is waited for on the *document* deadline.
///
/// The other half of the bounds `blob_put_chunk` chooses, and the half
/// nothing reached: the cap it passes is pinned by the case above, and its
/// deadline was asserted nowhere at all, so a mutant passing
/// [`super::BLOB_IDLE_TIMEOUT`] here survived the whole suite. It is the
/// same omission one site along as the two the previous round carried a
/// lower bound to, on the more frequently driven of the two byte routes — an
/// upload writes one of these per chunk.
///
/// Pinned by the diagnostic rather than by a timing window alone, because
/// the window that separates two seconds from fifteen is exactly the window
/// a loaded machine eats. The window is asserted too, from below: an upper
/// bound on its own leaves every shorter value passing.
#[tokio::test]
async fn a_stalled_chunk_upload_ack_is_cut_off_on_the_document_deadline() {
    let relay = relay::start(vec![relay::Canned::json_then_stall(200, r#"{"ok"#)]).await;
    let mut t = dial(&relay);

    let started = tokio::time::Instant::now();
    let err = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        t.blob_put_chunk("up-1", 0, b"sealed-chunk-bytes"),
    )
    .await
    .expect("the read is bounded by the client, not by this harness")
    .expect_err("the relay acked and then went quiet");

    assert!(
        matches!(&err, TransportError::Unavailable(m) if m.contains("no data for 2s")),
        "an ack is a document, so the deadline that ran is the document one — the \
             attachment's fifteen seconds belongs to the body an attachment is: {err}"
    );
    let elapsed = started.elapsed();
    // A lower bound only: the diagnostic names the two seconds that ran,
    // and the harness timeout bounds the wait.
    assert!(
        elapsed >= std::time::Duration::from_millis(1_500),
        "and it came back on that deadline and not before it: {elapsed:?}"
    );
}

/// A commit the relay under-described or overstated is a malformed reply,
/// not a commit of zero.
///
/// `size_bytes` and `chunk_count` are required fields of the description's
/// `FinalizeResponse`. The hand-written reader this route had took a missing
/// one as zero and a `chunk_count` past `u32` as zero too, which made a
/// commit the relay never stated indistinguishable from an empty one (#774).
/// Each case below is reachable from a relay that answers the route and
/// omits, overflows or negates a field, and each is refused.
#[tokio::test]
async fn a_commit_with_fields_missing_or_out_of_range_is_a_protocol_error() {
    let blob = format!("blb_{}", "0f".repeat(16));
    let relay = relay::start(vec![
        relay::Canned::json(200, &format!(r#"{{"blob_id":"{blob}"}}"#)),
        relay::Canned::json(
            200,
            &format!(r#"{{"blob_id":"{blob}","size_bytes":9,"chunk_count":4294967297}}"#),
        ),
        relay::Canned::json(
            200,
            &format!(r#"{{"blob_id":"{blob}","size_bytes":-1,"chunk_count":1}}"#),
        ),
        relay::Canned::json(200, r#"{"size_bytes":9,"chunk_count":1}"#),
    ])
    .await;
    let mut t = dial(&relay);

    let bare = t
        .blob_finalize("up-1", &[0x22u8; 32], &[[0x33u8; 32]])
        .await
        .expect_err("a size nobody sent is not invented");
    assert!(
        matches!(&bare, TransportError::Protocol(m) if m.contains("size_bytes")),
        "{bare}"
    );

    let wide = t
        .blob_finalize("up-1", &[0x22u8; 32], &[[0x33u8; 32]])
        .await
        .expect_err("a count past u32 is refused");
    assert!(
        matches!(&wide, TransportError::Protocol(m) if m.contains("chunk_count")),
        "not truncated into a plausible one: the fixture is 2^32 + 1, so a narrowing \
             cast would read 1: {wide}"
    );

    let negative = t
        .blob_finalize("up-1", &[0x22u8; 32], &[[0x33u8; 32]])
        .await
        .expect_err("a negative size is refused");
    assert!(
        matches!(&negative, TransportError::Protocol(m) if m.contains("size_bytes")),
        "{negative}"
    );

    let err = t
        .blob_finalize("up-1", &[0x22u8; 32], &[[0x33u8; 32]])
        .await
        .expect_err("a commit with no blob id names nothing");
    assert!(
        matches!(&err, TransportError::Protocol(m) if m.contains("blob_id")),
        "{err}"
    );
}

/// A chunk read returns the ciphertext, and tells the relay's two `404`s
/// apart: past the end of a blob that is there, and no such blob. A `404` with
/// neither code — a proxy, or a relay with no such route — is a failure, since
/// read as "not here" it would count a fetch against a blob nobody was asked
/// about.
#[tokio::test]
async fn a_chunk_read_separates_the_bytes_the_end_and_the_absent() {
    let relay = relay::start(vec![
        relay::Canned::bytes(200, b"sealed"),
        relay::Canned::json(404, r#"{"code":"BLOB_CHUNK_MISSING"}"#),
        relay::Canned::json(404, r#"{"code":"BLOB_NOT_FOUND"}"#),
        relay::Canned::empty(404),
        relay::Canned::json(503, r#"{"code":"RELAY_STORAGE_UNAVAILABLE"}"#),
    ])
    .await;
    let mut t = dial(&relay);
    let blob = [0x0fu8; 16];

    assert_eq!(
        t.blob_fetch_chunk(&blob, 7, None).await.expect("the bytes"),
        BlobChunk::Bytes(b"sealed".to_vec())
    );
    assert_eq!(
        t.blob_fetch_chunk(&blob, 8, None).await.expect("an answer"),
        BlobChunk::PastEnd
    );
    assert_eq!(
        t.blob_fetch_chunk(&blob, 0, None).await.expect("an answer"),
        BlobChunk::Absent
    );
    t.blob_fetch_chunk(&blob, 0, None)
        .await
        .expect_err("a 404 nobody signed with a code says nothing of the blob");
    let err = t
        .blob_fetch_chunk(&blob, 0, None)
        .await
        .expect_err("an outage is not a 404");
    assert_eq!(code_of(&err), "RELAY_STORAGE_UNAVAILABLE");

    let seen = relay.seen();
    assert_eq!(seen[0].method, "GET");
    assert_eq!(
        seen[0].path,
        format!("/api/v1/blobs/blb_{}/chunks/7", "0f".repeat(16))
    );
    assert!(seen[0].body.is_empty(), "a bodiless GET sends no body");
    assert_eq!(
        seen[0].header("content-type"),
        None,
        "and advertises no media type it is not sending"
    );
    assert_byte_binding(&seen[0]);
}

/// A damaged chunk is refused at the end, in the code that makes the core drop
/// the upload id and send every chunk again.
#[tokio::test]
async fn a_finalize_over_a_damaged_chunk_spends_the_upload_id() {
    let relay = relay::start(vec![relay::Canned::json(
        400,
        r#"{"code":"BLOB_HASH_MISMATCH"}"#,
    )])
    .await;
    let err = dial(&relay)
        .blob_finalize("up-1", &[7; 32], &[[8; 32]])
        .await
        .expect_err("refused");
    assert_eq!(code_of(&err), "SYNC_OP_INVALID");
}

/// What a resumed upload asks first: the chunks held, or that the upload is no
/// longer open.
#[tokio::test]
async fn an_upload_status_is_the_chunks_held_or_a_spent_upload() {
    let relay = relay::start(vec![
        relay::Canned::json(200, r#"{"held_chunks":[0,2]}"#),
        relay::Canned::json(404, r#"{"code":"SYNC_OP_INVALID"}"#),
        relay::Canned::empty(404),
    ])
    .await;
    let mut t = dial(&relay);
    assert_eq!(
        t.blob_upload_status("up-1").await.expect("an answer"),
        Some(vec![0, 2])
    );
    assert_eq!(t.blob_upload_status("up-1").await.expect("an answer"), None);
    t.blob_upload_status("up-1")
        .await
        .expect_err("a relay with no such route has not said the upload is spent");
    assert_eq!(relay.seen()[0].path, "/api/v1/blobs/uploads/up-1");
    assert_byte_binding(&relay.seen()[0]);
}

/// A deletion names the op that removed the blob and how long it has been gone,
/// and both it and a restore read back what became of the blob. An answer that
/// does not say is a failure, and so is that of a relay with no such route:
/// neither has said that the blob is gone.
#[tokio::test]
async fn a_blob_is_deleted_and_restored_by_name() {
    let relay = relay::start(vec![
        relay::Canned::json(
            202,
            r#"{"period_ends_in_ms":9,"held":true,"collected":false}"#,
        ),
        relay::Canned::json(202, r#"{"collect_after_ms":9}"#),
        relay::Canned::json(200, r#"{"held":false,"erased":true}"#),
        relay::Canned::empty(204),
        relay::Canned::empty(404),
    ])
    .await;
    let mut t = dial(&relay);
    let blob = [0x0fu8; 16];
    let removed = RemovedBlob {
        removed_by: RemovingOp {
            stream_id: [0x5a; 16],
            device_id: [0xd1; 16],
            seq: 42,
        },
        removed_for_ms: 7,
        period_over: true,
    };
    assert_eq!(
        t.blob_delete(&blob, &removed).await.expect("an answer"),
        BlobRemoval {
            period_ends_in_ms: 9,
            held: true,
            collected: false,
        }
    );
    t.blob_delete(&blob, &removed)
        .await
        .expect_err("an older relay's answer");
    assert_eq!(
        t.blob_restore(&blob).await.expect("an answer"),
        BlobRestored {
            held: false,
            erased: true,
        }
    );
    t.blob_restore(&blob).await.expect_err("no answer in it");
    t.blob_restore(&blob).await.expect_err("no such route");

    let seen = relay.seen();
    assert_eq!(seen[0].method, "DELETE");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&seen[0].body).expect("JSON"),
        serde_json::json!({
            "stream_id": "5a".repeat(16),
            "device_id": "d1".repeat(16),
            "seq": 42,
            "removed_for_ms": 7,
            "period_over": true,
        })
    );
    assert_json_binding(&seen[0]);
    assert_eq!(seen[2].method, "POST");
    assert_eq!(
        seen[2].path,
        format!("/api/v1/blobs/blb_{}/restore", "0f".repeat(16))
    );
    assert_byte_binding(&seen[2]);
}

/// The second transport asks the same relay as the same device, with the
/// bearer it was handed, or its parent's when handed none.
#[tokio::test]
async fn a_blob_channel_carries_the_binding_and_the_newest_bearer() {
    let relay = relay::start(vec![relay::Canned::bytes(200, b"x"); 2]).await;
    let parent = SseTransport::connect_with_bearer(&relay.base, Some("dialled"))
        .with_device_signer(signer(NOW_MS));
    for bearer in [Some("renewed"), None] {
        parent
            .blob_channel(bearer)
            .expect("a second connection")
            .blob_fetch_chunk(&[1; 16], 0, None)
            .await
            .expect("served");
    }
    let seen = relay.seen();
    assert_eq!(seen[0].header("authorization"), Some("Bearer renewed"));
    assert_eq!(seen[1].header("authorization"), Some("Bearer dialled"));
    assert_byte_binding(&seen[0]);
}

/// Every blob operation reports a refusal rather than a quiet success.
///
/// The chunk `PUT` is the one that matters most: it returns `Ok(())` on
/// success, so a refusal read as success would leave `finalize` asking the
/// relay to commit chunks it never received.
#[tokio::test]
async fn every_blob_operation_reports_a_refusal_rather_than_a_quiet_success() {
    let refused = relay::Canned::json(503, r#"{"code":"RELAY_STORAGE_UNAVAILABLE"}"#);
    let relay = relay::start(vec![refused.clone(), refused.clone(), refused]).await;
    let mut t = dial(&relay);

    assert_eq!(
        code_of(&t.blob_init(&[1u8; 16], 1, 9).await.expect_err("refused")),
        "RELAY_STORAGE_UNAVAILABLE"
    );
    assert_eq!(
        code_of(
            &t.blob_put_chunk("up-1", 0, b"x")
                .await
                .expect_err("refused")
        ),
        "RELAY_STORAGE_UNAVAILABLE"
    );
    assert_eq!(
        code_of(
            &t.blob_finalize("up-1", &[2u8; 32], &[[3u8; 32]])
                .await
                .expect_err("refused")
        ),
        "RELAY_STORAGE_UNAVAILABLE"
    );
}

/// A relay that answers an upload with no id at all is a malformed
/// exchange, not an upload under the empty string.
#[tokio::test]
async fn an_upload_the_relay_named_nothing_is_a_protocol_error() {
    let relay = relay::start(vec![
        relay::Canned::json(200, "{}"),
        relay::Canned::json(200, r#"{"size_bytes":9}"#),
    ])
    .await;
    let mut t = dial(&relay);

    let err = t
        .blob_init(&[1u8; 16], 1, 9)
        .await
        .expect_err("no upload id");
    assert!(
        matches!(&err, TransportError::Protocol(m) if m.contains("upload_id")),
        "{err}"
    );
    let err = t
        .blob_finalize("up-1", &[2u8; 32], &[[3u8; 32]])
        .await
        .expect_err("no blob id");
    assert!(
        matches!(&err, TransportError::Protocol(m) if m.contains("blob_id")),
        "{err}"
    );
}

/// Two requests: one that asks for the relay's time and says nothing, and one
/// that names it. A relay with no such route has heard neither.
#[tokio::test]
async fn a_device_says_it_has_told_of_its_restores() {
    let relay = relay::start(vec![
        relay::Canned::json(200, r#"{"now_ms":77}"#),
        relay::Canned::json(200, r#"{"now_ms":78}"#),
        relay::Canned::empty(404),
    ])
    .await;
    let mut t = dial(&relay);
    assert_eq!(t.blob_restores_told(None).await.expect("the time"), 77);
    assert_eq!(t.blob_restores_told(Some(77)).await.expect("said"), 78);
    t.blob_restores_told(Some(78))
        .await
        .expect_err("no such route");
    let body = |n: usize| -> serde_json::Value {
        serde_json::from_slice(&relay.seen()[n].body).expect("JSON")
    };
    assert_eq!(relay.seen()[1].path, "/api/v1/blobs/told");
    assert_eq!(body(0)["as_of_ms"], serde_json::Value::Null);
    assert_eq!(body(1), serde_json::json!({ "as_of_ms": 77 }));
}
