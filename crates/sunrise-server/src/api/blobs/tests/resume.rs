//! What lets a transfer carry on from where it stopped: the upload status, the
//! read by chunk, and taking a tombstone back.

use super::{
    assert_not_in_force, assert_upload_refused, get_as, grant_to_bob, hex_hash, init, put_chunk,
    register_grant, sharing_relay, sharing_state, upload, CHUNKS, SHARED_STREAM,
};
use crate::api::error::codes;
use crate::api::testing::{Client, Res, BEARER, SECOND_BEARER};
use crate::config::LimitsConfig;
use crate::state::ServerState;
use crate::ServerConfig;
use kynos::http::{Method, StatusCode};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn relay_with(limits: LimitsConfig) -> (Client, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("a temp dir");
    let state = ServerState::new(ServerConfig {
        blob_root: Some(dir.path().to_path_buf()),
        limits,
        ..ServerConfig::default()
    });
    (Client::from_state(state), dir)
}

async fn status(client: &Client, bearer: &str, upload_id: &str) -> Res {
    get_as(
        client,
        bearer,
        &format!("/api/v1/blobs/uploads/{upload_id}"),
    )
    .await
}

fn held(res: &Res) -> serde_json::Value {
    res.assert_status(StatusCode::OK);
    res.json()["held_chunks"].clone()
}

async fn chunk(client: &Client, blob_id: &str, idx: u32) -> Res {
    let path = format!("/api/v1/blobs/{blob_id}/chunks/{idx}");
    client.send(Method::GET, &path, None).await
}

async fn restore(client: &Client, blob_id: &str) -> Res {
    let path = format!("/api/v1/blobs/{blob_id}/restore");
    client.send(Method::POST, &path, None).await
}

async fn finalize(client: &Client, upload_id: &str, chunks: &[&[u8]]) -> Res {
    client
        .send(
            Method::POST,
            "/api/v1/blobs/finalize",
            Some(&serde_json::json!({
                "upload_id": upload_id,
                "content_hash": hex_hash(&chunks.concat()),
                "chunk_hashes": chunks.iter().map(|c| hex_hash(c)).collect::<Vec<_>>(),
            })),
        )
        .await
}

/// An upload cut off part-way says what arrived, takes only the rest, and
/// commits.
#[tokio::test]
async fn an_interrupted_upload_is_finished_from_what_the_relay_holds() {
    let (client, _guard) = Client::with_blob_root();
    let upload_id = init(&client, 2).await;
    assert_eq!(
        held(&status(&client, BEARER, &upload_id).await),
        serde_json::json!([])
    );
    // The second arrived and the first was lost with the connection.
    put_chunk(&client, &upload_id, 1, CHUNKS[1]).await;
    assert_eq!(
        held(&status(&client, BEARER, &upload_id).await),
        serde_json::json!([1])
    );
    put_chunk(&client, &upload_id, 0, CHUNKS[0]).await;
    finalize(&client, &upload_id, &CHUNKS)
        .await
        .assert_status(StatusCode::OK);

    let spent = status(&client, BEARER, &upload_id).await;
    assert_upload_refused(&spent, "a finalized upload is no longer open");
}

/// A finalize reads and writes every chunk, and fsyncs each it writes. None
/// of that is done on the thread the sessions are served from: on a runtime
/// with one thread, something else still runs all the way through it.
#[tokio::test]
async fn a_finalize_leaves_the_worker_free() {
    let (client, _guard) = Client::with_blob_root();
    let chunks: Vec<Vec<u8>> = (0..40u8).map(|i| vec![i; 1000]).collect();
    let chunks: Vec<&[u8]> = chunks.iter().map(Vec::as_slice).collect();
    let upload_id = init(&client, 40).await;
    for (idx, chunk) in (0u32..).zip(&chunks) {
        put_chunk(&client, &upload_id, idx, chunk).await;
    }
    let turns = Arc::new(AtomicU64::new(0));
    let other = tokio::spawn({
        let turns = Arc::clone(&turns);
        async move {
            loop {
                turns.fetch_add(1, Ordering::Relaxed);
                tokio::task::yield_now().await;
            }
        }
    });
    tokio::task::yield_now().await;
    let before = turns.load(Ordering::Relaxed);
    finalize(&client, &upload_id, &chunks)
        .await
        .assert_status(StatusCode::OK);
    let ran = turns.load(Ordering::Relaxed) - before;
    other.abort();
    assert!(ran >= 120, "two reads and a write a chunk, and {ran} turns");
}

/// A client that stops waiting for its finalize does not stop it, so its next
/// attempt finds the blob rather than starting the commit over.
#[tokio::test]
async fn a_finalize_outlives_the_client_that_asked() {
    let (client, guard) = Client::with_blob_root();
    let chunks: Vec<Vec<u8>> = (0..60u8).map(|i| vec![i; 1000]).collect();
    let chunks: Vec<&[u8]> = chunks.iter().map(Vec::as_slice).collect();
    let upload_id = init(&client, 60).await;
    for (idx, chunk) in (0u32..).zip(&chunks) {
        put_chunk(&client, &upload_id, idx, chunk).await;
    }
    {
        let asked = finalize(&client, &upload_id, &chunks);
        tokio::pin!(asked);
        // Gone once the first chunk is being committed, or never on a disk
        // quick enough to have finished.
        while !guard.path().join("committed").is_dir() {
            tokio::select! {
                _ = &mut asked => break,
                () = tokio::time::sleep(Duration::from_millis(1)) => {}
            }
        }
    }
    let blob_id = format!("blb_{}", &hex_hash(&chunks.concat())[..32]);
    let last = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let res = chunk(&client, &blob_id, 59).await;
            if res.status == StatusCode::OK {
                return res.bytes;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    assert_eq!(last.await.expect("it was committed"), chunks[59]);
}

/// One account's open upload is not open for another, and says so in the
/// words it uses for one that never existed.
#[tokio::test]
async fn an_upload_is_only_its_own_accounts_to_ask_about() {
    let (client, _clock, _guard) = sharing_relay();
    let upload_id = init(&client, 1).await;
    let theirs = status(&client, SECOND_BEARER, &upload_id).await;
    assert_upload_refused(&theirs, "another account's upload");
    let never = status(&client, BEARER, &format!("up_{}", "0".repeat(32))).await;
    assert_eq!(theirs.bytes, never.bytes, "no oracle for open uploads");
}

/// A reader takes the blob a chunk at a time, and the two ways of finding
/// nothing are told apart: past the end, and no blob at all.
#[tokio::test]
async fn a_blob_reads_back_a_chunk_at_a_time() {
    let (client, _guard) = Client::with_blob_root();
    let blob_id = upload(&client, &CHUNKS).await;
    for (idx, want) in (0u32..).zip(CHUNKS) {
        let res = chunk(&client, &blob_id, idx).await;
        res.assert_status(StatusCode::OK);
        assert_eq!(res.bytes, want);
    }
    let past = chunk(&client, &blob_id, 2).await;
    past.assert_status(StatusCode::NOT_FOUND);
    assert_eq!(past.json()["code"], codes::BLOB_CHUNK_MISSING);
    let gone = chunk(&client, &format!("blb_{}", "0".repeat(32)), 0).await;
    gone.assert_status(StatusCode::NOT_FOUND);
    assert_eq!(gone.json()["code"], codes::BLOB_NOT_FOUND);

    assert_eq!(
        client
            .metrics
            .get_with("sunrise_blob_bytes_total", &[("direction", "download")]),
        CHUNKS.concat().len() as u64
    );
    assert_eq!(
        client.metrics.get("sunrise_blob_fetch_total"),
        1,
        "one blob read is one fetch however many requests it took"
    );
}

/// The download budget is spent by the chunk, so a budget a whole blob would
/// have put in debt still serves the first chunk and refuses only the next.
#[tokio::test]
async fn a_chunk_is_charged_for_itself_alone() {
    let (client, _guard) = relay_with(LimitsConfig {
        blob_download_bytes_per_min: CHUNKS[0].len() as u64,
        ..LimitsConfig::default()
    });
    let blob_id = upload(&client, &CHUNKS).await;
    chunk(&client, &blob_id, 0)
        .await
        .assert_status(StatusCode::OK);
    let refused = chunk(&client, &blob_id, 1).await;
    refused.assert_status(StatusCode::TOO_MANY_REQUESTS);
    assert!(refused.headers.contains_key("retry-after"));
}

/// The read by chunk honours a viewer grant exactly as the whole read does.
#[tokio::test]
async fn a_viewer_reads_chunks_through_a_grant_in_force_and_no_other() {
    let (client, _clock, _guard) = sharing_relay();
    let blob_id = upload(&client, &CHUNKS).await;
    let grant = grant_to_bob(&client, SHARED_STREAM, 1, None).await;
    let unclaimed = register_grant(&client, SHARED_STREAM, 2, None).await;
    let path = |grant: &str| format!("/api/v1/blobs/{blob_id}/chunks/1?grant={grant}");

    let res = get_as(&client, SECOND_BEARER, &path(&grant)).await;
    res.assert_status(StatusCode::OK);
    assert_eq!(res.bytes, CHUNKS[1]);

    let own = format!("/api/v1/blobs/{blob_id}/chunks/1");
    get_as(&client, SECOND_BEARER, &own)
        .await
        .assert_status(StatusCode::NOT_FOUND);
    let unknown = get_as(&client, SECOND_BEARER, &path(&"0".repeat(32))).await;
    let res = get_as(&client, SECOND_BEARER, &path(&unclaimed)).await;
    assert_not_in_force(&res, &unknown, "an unclaimed grant");
}

/// A removal called off is not collected, however late it was called off, and
/// one left alone is. From then on a restore hears that the blob is erased,
/// which is not what it hears of one that never arrived.
#[tokio::test]
async fn a_restored_blob_outlives_its_removal() {
    const DAY_MS: u64 = 24 * 60 * 60 * 1000;
    let (state, clock, _guard) = sharing_state();
    let client = Client::from_state(state.clone());
    let blob_id = upload(&client, &CHUNKS).await;
    let removal = serde_json::json!({
        "stream_id": SHARED_STREAM,
        "device_id": "0".repeat(32),
        "seq": 1,
        "removed_for_ms": 0,
        "period_over": true,
    });
    let path = format!("/api/v1/blobs/{blob_id}");
    // No device signs here, so the relay waits out a second period.
    let remove_until_confirmed = |from: u64| {
        let (client, clock, path, removal) = (&client, &clock, &path, &removal);
        async move {
            for at in [from, from + 60 * DAY_MS] {
                clock.set(at);
                client
                    .send(Method::DELETE, path, Some(removal))
                    .await
                    .assert_status(StatusCode::ACCEPTED);
            }
            clock.set(from + 61 * DAY_MS);
        }
    };
    let pass = |at: u64| {
        let state = &state;
        async move {
            crate::admin::maintenance::run(state, at, false)
                .await
                .expect("a maintenance pass")
                .blobs_collected
        }
    };
    let answer = |res: &Res| {
        let said = res.json();
        (said["held"] == true, said["erased"] == true)
    };

    remove_until_confirmed(super::T0_MS).await;
    for _ in 0..2 {
        let res = restore(&client, &blob_id).await;
        res.assert_status(StatusCode::OK);
        assert_eq!(answer(&res), (true, false));
    }
    assert_eq!(pass(super::T0_MS + 62 * DAY_MS).await, 0);
    chunk(&client, &blob_id, 0)
        .await
        .assert_status(StatusCode::OK);

    let again = super::T0_MS + 100 * DAY_MS;
    remove_until_confirmed(again).await;
    assert_eq!(pass(again + 62 * DAY_MS).await, 1);
    let gone = restore(&client, &blob_id).await;
    assert_eq!(answer(&gone), (false, true));
    let never = restore(&client, &format!("blb_{}", "0".repeat(32))).await;
    assert_eq!(answer(&never), (false, false));
}

/// What `finalize` commits is what it hashed: a blob over the ceiling is
/// refused as the total passes it, with nothing committed.
#[tokio::test]
async fn finalize_refuses_an_upload_over_the_ceiling() {
    let (client, _guard) = relay_with(LimitsConfig::disabled());
    let upload_id = init(&client, 1).await;
    let big = vec![7u8; super::super::MAX_CHUNK_BYTES];
    let count = usize::try_from(super::super::MAX_BLOB_BYTES).unwrap() / big.len() + 1;
    for idx in 0..u32::try_from(count).unwrap() {
        assert_eq!(
            put_chunk(&client, &upload_id, idx, &big).await,
            StatusCode::NO_CONTENT
        );
    }
    let hash = hex_hash(&big);
    let res = client
        .send(
            Method::POST,
            "/api/v1/blobs/finalize",
            Some(&serde_json::json!({
                "upload_id": upload_id,
                "content_hash": hash,
                "chunk_hashes": vec![hash; count],
            })),
        )
        .await;
    res.assert_status(StatusCode::BAD_REQUEST);
    assert_eq!(res.json()["code"], codes::VALIDATION_INVALID);
}
