//! The per-device and per-account budgets, through the handlers that charge
//! them.
//!
//! Each test sets one budget low enough to reach in a few requests and leaves
//! the per-address groups at their defaults, so the refusal it sees is the
//! budget's and nothing else's.

use crate::api::error::codes;
use crate::api::testing::{code_of, register_device, send_signed, send_signed_with, Client, Res};
use crate::config::LimitsConfig;
use crate::state::ServerState;
use crate::ServerConfig;
use kynos::http::body::Body;
use kynos::http::{HeaderName, HeaderValue, Method, Request, StatusCode};
use sunrise_wire_protocol::{Capability, CapabilityBits};

fn client(limits: LimitsConfig) -> (Client, crate::api::ratelimit::Limiter, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("a temp dir");
    let state = ServerState::new(ServerConfig {
        blob_root: Some(dir.path().to_path_buf()),
        limits,
        ..ServerConfig::default()
    });
    let limiter = state.limiter.clone();
    (Client::from_state(state), limiter, dir)
}

fn hello() -> serde_json::Value {
    use sunrise_cbor::version::{CRYPTO_SUITE_V, DOC_SCHEMA_V, WIRE_PROTO_V};
    serde_json::json!({
        "client_app_v": "0.1.0",
        "client_platform": "test",
        "wire_proto_supported": [u32::from(WIRE_PROTO_V)],
        "doc_schema_min": u32::from(DOC_SCHEMA_V),
        "doc_schema_max": u32::from(DOC_SCHEMA_V),
        "crypto_suite_supported": [u32::from(CRYPTO_SUITE_V)],
        "capabilities": sunrise_wire_protocol::REQUIRED_CLIENT_BITS.0
            | CapabilityBits::EMPTY.with(Capability::SrvTokenRefresh).0,
        "trace": "01J000000000000000000000000",
    })
}

async fn session(client: &Client) -> Res {
    client
        .send(Method::POST, "/api/v1/sync/session", Some(&hello()))
        .await
}

fn assert_limited(res: &Res, (scope, reason): (&str, &str), client: &Client, endpoint: &str) {
    res.assert_status(StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(code_of(res), codes::RATE_LIMITED);
    assert!(res.headers.contains_key("retry-after"));
    assert_eq!(
        client.metrics.get_with(
            "sunrise_ratelimit_rejected_total",
            &[("endpoint", endpoint), ("scope", scope), ("reason", reason)]
        ),
        1,
        "the refusal is counted under {endpoint} / {scope} / {reason}"
    );
}

/// New sessions are budgeted per device: one device spending its budget does
/// not spend another's.
#[tokio::test]
async fn sessions_are_budgeted_per_device() {
    let (client, _, _dir) = client(LimitsConfig {
        sessions_per_5min: 1,
        ..LimitsConfig::default()
    });
    let (a, ka) = register_device(&client, 7, "a", None).await;
    let (b, kb) = register_device(&client, 8, "b", None).await;
    let open = |id, key| {
        let client = &client;
        let body = hello();
        async move { send_signed(client, "POST", "/api/v1/sync/session", id, key, Some(&body)).await }
    };

    open(&a, &ka).await.assert_status(StatusCode::CREATED);
    let refused = open(&a, &ka).await;
    assert_limited(
        &refused,
        ("device", "sessions"),
        &client,
        "/api/v1/sync/session",
    );
    open(&b, &kb).await.assert_status(StatusCode::CREATED);
}

/// A caller that signs with no device — the single-tenant self-host case — is
/// budgeted by its account, and the label says so.
#[tokio::test]
async fn a_caller_with_no_device_is_budgeted_by_account() {
    let (client, _, _dir) = client(LimitsConfig {
        sessions_per_5min: 1,
        ..LimitsConfig::default()
    });
    session(&client).await.assert_status(StatusCode::CREATED);
    assert_limited(
        &session(&client).await,
        ("account", "sessions"),
        &client,
        "/api/v1/sync/session",
    );
}

/// Every sync route draws on one request budget per device, whatever the
/// request went on to do, and one device behind an address spending it leaves
/// the others behind that address alone.
#[tokio::test]
async fn sync_requests_are_budgeted_per_device_across_the_six_routes() {
    let (client, _, _dir) = client(LimitsConfig {
        sync_requests_per_min: 1,
        ..LimitsConfig::default()
    });
    let routes = [
        ("POST", "/api/v1/sync/session", Some(hello())),
        (
            "POST",
            "/api/v1/sync/session/refresh",
            Some(serde_json::json!({ "token": "t" })),
        ),
        (
            "POST",
            "/api/v1/sync/subscribe",
            Some(serde_json::json!({ "streams": [] })),
        ),
        (
            "POST",
            "/api/v1/sync/heads",
            Some(serde_json::json!({ "streams": [] })),
        ),
        (
            "POST",
            "/api/v1/sync/ops",
            Some(serde_json::json!({
                "stream_id": hex::encode([0x11; 16]), "batch_id": 1, "ops": [],
            })),
        ),
        ("GET", "/api/v1/sync/events", None),
    ];
    let (a, ka) = register_device(&client, 7, "a", None).await;
    let (b, kb) = register_device(&client, 8, "b", None).await;
    send_signed(
        &client,
        "POST",
        "/api/v1/sync/session",
        &a,
        &ka,
        Some(&hello()),
    )
    .await
    .assert_status(StatusCode::CREATED);
    for (method, path, body) in &routes {
        let refused = send_signed_with(
            &client,
            method,
            path,
            &a,
            &ka,
            body.as_ref(),
            &[("x-sunrise-session", "s")],
        )
        .await;
        assert_limited(&refused, ("device", "sync_requests"), &client, path);
    }
    send_signed(
        &client,
        "POST",
        "/api/v1/sync/session",
        &b,
        &kb,
        Some(&hello()),
    )
    .await
    .assert_status(StatusCode::CREATED);
}

/// The pair-attempt limits are configuration, and a refusal is counted with
/// every other `429`, under what it was over.
#[tokio::test]
async fn pair_attempts_are_configured_and_counted() {
    use base64::Engine as _;
    let b64 = |b: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b);
    let open = |client: Client, id: u8| async move {
        let res = client
            .send(
                Method::POST,
                "/api/v1/pairing/send",
                Some(&serde_json::json!({
                    "pair_id": b64(&[id; 16]), "role": "new_device", "index": 0,
                    "message": b64(&[1]),
                })),
            )
            .await;
        (client, res)
    };
    let lookup = serde_json::json!({ "code": "000000" });

    let (per_account, _, _dir) = client(LimitsConfig {
        pair_attempts_per_hour: 1,
        ..LimitsConfig::default()
    });
    let (per_account, first) = open(per_account, 1).await;
    first.assert_status(StatusCode::OK);
    let (per_account, second) = open(per_account, 2).await;
    let send = "/api/v1/pairing/send";
    assert_limited(&second, ("account", "pair_attempts"), &per_account, send);
    let resolve = "/api/v1/pairing/resolve";
    per_account
        .send(Method::POST, resolve, Some(&lookup))
        .await
        .assert_status(StatusCode::NOT_FOUND);
    assert_limited(
        &per_account.send(Method::POST, resolve, Some(&lookup)).await,
        ("account", "pair_lookups"),
        &per_account,
        resolve,
    );

    let (per_address, _, _dir) = client(LimitsConfig {
        pair_attempts_per_address_per_hour: 1,
        ..LimitsConfig::default()
    });
    let (per_address, _) = open(per_address, 1).await;
    let (per_address, second) = open(per_address, 2).await;
    assert_limited(&second, ("ip", "pair_attempts"), &per_address, send);
}

/// Pairing and sync no longer share an address's bucket.
#[tokio::test]
async fn pairing_and_sync_are_separate_buckets() {
    let (client, _, _dir) = client(LimitsConfig {
        pairing_per_min: 1,
        ..LimitsConfig::default()
    });
    let resolve = "/api/v1/pairing/resolve";
    let lookup = serde_json::json!({ "code": "000000" });
    client
        .send(Method::POST, resolve, Some(&lookup))
        .await
        .assert_status(StatusCode::NOT_FOUND);
    assert_limited(
        &client.send(Method::POST, resolve, Some(&lookup)).await,
        ("ip", "pairing"),
        &client,
        resolve,
    );
    session(&client).await.assert_status(StatusCode::CREATED);
}

/// A request the limiter's store could not decide is admitted, and counted.
#[tokio::test]
async fn a_limiter_store_that_fails_admits_and_counts() {
    use crate::api::ratelimit::bucket::{Outcome, Quota, Unenforced};
    #[derive(Debug)]
    struct Down;
    #[async_trait::async_trait]
    impl crate::api::ratelimit::store::LimiterStore for Down {
        async fn take(&self, _: &str, quota: Quota, _: u64, _: u64) -> Outcome {
            Outcome::failed_open(quota.limit, Unenforced::StoreFailed)
        }
        async fn peek(&self, _: &str, quota: Quota, _: u64) -> Outcome {
            Outcome::failed_open(quota.limit, Unenforced::StoreFailed)
        }
    }
    let mut state = ServerState::new(ServerConfig::default());
    state.limiter = crate::api::ratelimit::Limiter::new(std::sync::Arc::new(Down));
    let client = Client::from_state(state);
    client
        .send(Method::GET, "/api/v1/meta", None)
        .await
        .assert_status(StatusCode::OK);
    assert_eq!(
        client.metrics.get_with(
            "sunrise_ratelimit_unenforced_total",
            &[("reason", "store_failed")]
        ),
        1
    );
}

/// An op batch costs one unit per op, so the budget bounds ops rather than
/// batches.
#[tokio::test]
async fn ops_are_charged_per_op() {
    // One op a second, bursting to ten.
    let (client, _, _dir) = client(LimitsConfig {
        ops_per_sec: 1,
        ..LimitsConfig::default()
    });
    let id = session(&client).await.json()["session_id"]
        .as_str()
        .expect("a session id")
        .to_owned();
    let batch = |n: usize, batch_id: u64| {
        let client = &client;
        let id = id.clone();
        async move {
            client
                .send_with(
                    Method::POST,
                    "/api/v1/sync/ops",
                    Some(crate::api::testing::BEARER),
                    Some(&serde_json::json!({
                        "stream_id": hex::encode([0x11; 16]),
                        "batch_id": batch_id,
                        "ops": vec!["AAAA"; n],
                    })),
                    &[("x-sunrise-session", &id)],
                )
                .await
        }
    };

    assert_ne!(batch(10, 1).await.status, StatusCode::TOO_MANY_REQUESTS);
    assert_limited(
        &batch(1, 2).await,
        ("account", "ops"),
        &client,
        "/api/v1/sync/ops",
    );
}

/// Chunk bytes are budgeted, and an upload counts against the account's open
/// uploads until it is finalized.
#[tokio::test]
async fn chunk_bytes_and_open_uploads_are_budgeted() {
    let (client, _, _dir) = client(LimitsConfig {
        blob_upload_bytes_per_min: 16,
        open_uploads: 1,
        ..LimitsConfig::default()
    });
    let init = || {
        let client = &client;
        async move {
            client
                .send(
                    Method::POST,
                    "/api/v1/blobs/init",
                    Some(&serde_json::json!({
                        "stream_id": "str_test", "chunk_count": 2, "size_bytes": 32,
                    })),
                )
                .await
        }
    };
    let first = init().await;
    first.assert_status(StatusCode::OK);
    let upload = first.json()["upload_id"].as_str().unwrap().to_owned();
    assert_limited(
        &init().await,
        ("account", "open_uploads"),
        &client,
        "/api/v1/blobs/init",
    );

    let put = |idx: u32, body: &'static [u8]| {
        let client = &client;
        let upload = upload.clone();
        async move {
            client
                .send_bytes(
                    Method::PUT,
                    &format!("/api/v1/blobs/{upload}/{idx}"),
                    "application/octet-stream",
                    body,
                    &[],
                )
                .await
        }
    };
    put(0, &[1; 16]).await.assert_status(StatusCode::NO_CONTENT);
    assert_limited(
        &put(1, &[2; 1]).await,
        ("account", "blob_up"),
        &client,
        "/api/v1/blobs/{upload_id}/{chunk_idx}",
    );
}

/// Finalizing an upload frees its slot, and a fetch is charged the blob's
/// whole size.
#[tokio::test]
async fn finalize_frees_the_slot_and_fetch_is_charged_by_size() {
    let (client, _, _dir) = client(LimitsConfig {
        open_uploads: 1,
        blob_download_bytes_per_min: 8,
        ..LimitsConfig::default()
    });
    let chunk: &[u8] = b"ciphertext";
    let hash = |b: &[u8]| hex::encode(blake3::hash(b).as_bytes());
    let res = client
        .send(
            Method::POST,
            "/api/v1/blobs/init",
            Some(&serde_json::json!({
                "stream_id": "str_test", "chunk_count": 1, "size_bytes": 10,
            })),
        )
        .await;
    let upload = res.json()["upload_id"].as_str().unwrap().to_owned();
    client
        .send_bytes(
            Method::PUT,
            &format!("/api/v1/blobs/{upload}/0"),
            "application/octet-stream",
            chunk,
            &[],
        )
        .await
        .assert_status(StatusCode::NO_CONTENT);
    let done = client
        .send(
            Method::POST,
            "/api/v1/blobs/finalize",
            Some(&serde_json::json!({
                "upload_id": upload,
                "content_hash": hash(chunk),
                "chunk_hashes": [hash(chunk)],
            })),
        )
        .await;
    done.assert_status(StatusCode::OK);
    let blob = done.json()["blob_id"].as_str().unwrap().to_owned();

    // The slot is free again.
    client
        .send(
            Method::POST,
            "/api/v1/blobs/init",
            Some(&serde_json::json!({
                "stream_id": "str_test", "chunk_count": 1, "size_bytes": 10,
            })),
        )
        .await
        .assert_status(StatusCode::OK);

    // Ten bytes against a bucket of eight: admitted from a full bucket, and
    // the debt refuses the next.
    let target = format!("/api/v1/blobs/{blob}");
    let fetch = || client.send(Method::GET, &target, None);
    fetch().await.assert_status(StatusCode::OK);
    assert_limited(
        &fetch().await,
        ("account", "blob_down"),
        &client,
        "/api/v1/blobs/{blob_id}",
    );
}

/// A device holds at most `streams` event streams, and a slot is released when
/// the client goes away — without waiting for the stream's next event.
#[tokio::test]
async fn event_streams_are_capped_and_released_on_disconnect() {
    let (client, limiter, _dir) = client(LimitsConfig {
        streams: 1,
        ..LimitsConfig::default()
    });
    let id = session(&client).await.json()["session_id"]
        .as_str()
        .expect("a session id")
        .to_owned();
    let open = || {
        let mut request = Request::new(Body::empty());
        *request.uri_mut() = "/api/v1/sync/events".parse().unwrap();
        request.headers_mut().insert(
            HeaderName::from_static("authorization"),
            HeaderValue::from_static(crate::api::testing::BEARER),
        );
        request.headers_mut().insert(
            HeaderName::from_static("x-sunrise-session"),
            HeaderValue::from_str(&id).unwrap(),
        );
        client.call(request)
    };

    let held = open().await;
    assert_eq!(held.status(), StatusCode::OK);
    let refused = open().await;
    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(refused.headers().contains_key("retry-after"));

    drop(held);
    // The stream's task notices the dropped receiver on its own schedule;
    // yield to it rather than sleep, under a bound.
    let mut released = false;
    for _ in 0..10_000 {
        if limiter.streams_held_total() == 0 {
            released = true;
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(released, "dropping the stream must release its slot");
    assert_eq!(open().await.status(), StatusCode::OK);
}
