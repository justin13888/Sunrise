//! The maintenance pass, driven through the real routes on an injected clock.

use super::maintenance::{self, Report};
use crate::api::testing::{register_device, send_signed_with, Client, Res};
use crate::blob::{Area, FsBlobs};
use crate::state::{Clock, ServerState};
use crate::ServerConfig;
use kynos::http::{Method, StatusCode};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const T0_MS: u64 = 1_800_000_000_000;
const HOUR_MS: u64 = 60 * 60 * 1000;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;
const STREAM: &str = "11111111111111111111111111111111";
const ORIGIN: &str = "22222222222222222222222222222222";

#[derive(Debug)]
struct TestClock(AtomicU64);

impl Clock for TestClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct Harness {
    client: Client,
    state: ServerState,
    clock: Arc<TestClock>,
    dir: tempfile::TempDir,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(TestClock(AtomicU64::new(T0_MS)));
        let state = ServerState::with_clock(
            ServerConfig {
                blob_root: Some(dir.path().to_path_buf()),
                // Loopback, so `/metrics` is mounted for the gauge tests.
                bind: "127.0.0.1:8443".to_owned(),
                ..ServerConfig::default()
            },
            clock.clone(),
        );
        Self {
            client: Client::from_state(state.clone()),
            state,
            clock,
            dir,
        }
    }

    fn at(&self, ms: u64) {
        self.clock.0.store(ms, Ordering::SeqCst);
    }

    async fn pass(&self) -> Report {
        maintenance::run(&self.state, self.clock.now_ms(), false)
            .await
            .unwrap()
    }

    /// The SQLite store under the seam, for the row-level assertions only a
    /// database can answer.
    fn db(&self) -> &crate::Store {
        self.state
            .store
            .as_sqlite()
            .expect("the default store is SQLite")
    }

    fn account_id(&self) -> String {
        let accounts = self.db().account_summaries().unwrap();
        assert_eq!(
            accounts.len(),
            1,
            "the self-host verifier maps to one account"
        );
        accounts[0].account_id.clone()
    }

    async fn send(&self, method: Method, path: &str, body: Option<serde_json::Value>) -> Res {
        self.client.send(method, path, body.as_ref()).await
    }

    /// Init, one chunk, finalize: the committed blob's id.
    async fn upload(&self, bytes: &[u8]) -> String {
        let upload_id = self.start_upload(bytes).await;
        let hash = hex::encode(blake3::hash(bytes).as_bytes());
        let res = self
            .send(
                Method::POST,
                "/api/v1/blobs/finalize",
                Some(serde_json::json!({
                    "upload_id": upload_id,
                    "content_hash": hash,
                    "chunk_hashes": [hash],
                })),
            )
            .await;
        res.assert_status(StatusCode::OK);
        res.json()["blob_id"].as_str().unwrap().to_owned()
    }

    /// Init and one chunk, never finalized: the upload id.
    async fn start_upload(&self, bytes: &[u8]) -> String {
        let res = self
            .send(
                Method::POST,
                "/api/v1/blobs/init",
                Some(serde_json::json!({
                    "stream_id": "str_test",
                    "chunk_count": 1,
                    "size_bytes": bytes.len(),
                })),
            )
            .await;
        res.assert_status(StatusCode::OK);
        let upload_id = res.json()["upload_id"].as_str().unwrap().to_owned();
        let put = self
            .client
            .send_bytes(
                Method::PUT,
                &format!("/api/v1/blobs/{upload_id}/0"),
                "application/octet-stream",
                bytes,
                &[],
            )
            .await;
        put.assert_status(StatusCode::NO_CONTENT);
        upload_id
    }

    /// One `/metrics` scrape's line for an unlabelled series, value only.
    async fn scraped(&self, series: &str) -> Option<String> {
        let res = self
            .client
            .send_as(Method::GET, "/metrics", None, None)
            .await;
        res.assert_status(StatusCode::OK);
        let body = String::from_utf8_lossy(&res.bytes).into_owned();
        body.lines()
            .find_map(|l| l.strip_prefix(series)?.strip_prefix(' ').map(str::to_owned))
    }

    /// Say, as no device in particular, that op `seq` removed the blob.
    async fn remove(&self, blob_id: &str, seq: u64) -> Res {
        self.send(
            Method::DELETE,
            &format!("/api/v1/blobs/{blob_id}"),
            Some(removal(seq)),
        )
        .await
    }

    /// Remove a blob and take it all the way to the pass that collects it.
    async fn collect(&self, blob_id: &str) -> Report {
        let removed_at = self.clock.now_ms();
        for at in [removed_at, removed_at + 60 * DAY_MS] {
            self.at(at);
            self.remove(blob_id, 1)
                .await
                .assert_status(StatusCode::ACCEPTED);
        }
        self.at(removed_at + 60 * DAY_MS + HOUR_MS);
        self.pass().await
    }

    async fn fetch(&self, blob_id: &str) -> StatusCode {
        self.send(Method::GET, &format!("/api/v1/blobs/{blob_id}"), None)
            .await
            .status
    }

    fn area(&self, area: Area) -> std::path::PathBuf {
        account_dir(self.dir.path(), area, &self.account_id())
    }
}

/// What a device says when it finds the blob removed by op `seq`.
fn removal(seq: u64) -> serde_json::Value {
    serde_json::json!({
        "stream_id": STREAM,
        "device_id": ORIGIN,
        "seq": seq,
        "removed_for_ms": 0,
        "period_over": true,
    })
}

/// Where the filesystem backend keeps `account_id`'s `area` under `root`.
fn account_dir(root: &Path, area: Area, account_id: &str) -> std::path::PathBuf {
    FsBlobs::new(root).account_dir(area, crate::account_ns::account_key(account_id))
}

fn hello() -> serde_json::Value {
    serde_json::json!({
        "client_app_v": "0.1.0",
        "client_platform": "test",
        "wire_proto_supported": [u32::from(sunrise_cbor::version::WIRE_PROTO_V)],
        "doc_schema_min": u32::from(sunrise_cbor::version::DOC_SCHEMA_V),
        "doc_schema_max": u32::from(sunrise_cbor::version::DOC_SCHEMA_V),
        "crypto_suite_supported": [u32::from(sunrise_cbor::version::CRYPTO_SUITE_V)],
        "capabilities": sunrise_wire_protocol::REQUIRED_CLIENT_BITS.0,
        "trace": "01J000000000000000000000000",
    })
}

/// Open a session as a signed device and subscribe with one cursor on
/// `(STREAM, ORIGIN)`: the acknowledgement a tombstone's quorum reads.
async fn declare(h: &Harness, device: &(String, ed25519_dalek::SigningKey), applied_seq: u64) {
    let (id, key) = device;
    let res = send_signed_with(
        &h.client,
        "POST",
        "/api/v1/sync/session",
        id,
        key,
        Some(&hello()),
        &[],
    )
    .await;
    res.assert_status(StatusCode::CREATED);
    let session = res.json()["session_id"].as_str().unwrap().to_owned();
    let body = serde_json::json!({
        "streams": [{
            "stream_id": STREAM,
            "cursors": [{ "device_id": ORIGIN, "last_applied_seq": applied_seq }],
        }]
    });
    send_signed_with(
        &h.client,
        "POST",
        "/api/v1/sync/subscribe",
        id,
        key,
        Some(&body),
        &[("x-sunrise-session", &session)],
    )
    .await
    .assert_status(StatusCode::NO_CONTENT);
}

/// One frame in the relay log of `channel`, which is `account_id`'s.
fn store_frame(h: &Harness, account_id: &str, channel: crate::relay::StreamKey) {
    let caps = h.state.durable_caps;
    h.db()
        .relay_append(account_id, channel, b"op", &[], 0, None, 1, T0_MS, caps)
        .unwrap();
}

/// **The whole deletion, end to end.** An account with devices, a push
/// token, relay frames, a channel in the in-memory ring, and both a committed
/// blob and an unfinished upload is deleted through the two routes; nothing
/// changes inside the grace period; past it one pass leaves no row carrying
/// the account's id or its hash, neither blob directory, and no ring channel,
/// while another account's channel stays.
#[tokio::test]
async fn a_deleted_account_is_erased_completely_after_the_grace_period() {
    let h = Harness::new();
    let (device_id, _key) = register_device(&h.client, 7, "phone", None).await;
    let _second = register_device(&h.client, 8, "laptop", None).await;
    let account_id = h.account_id();
    h.db()
        .upsert_push_token(&device_id, "apns", "tok", T0_MS)
        .unwrap();
    let account_h = crate::account_ns::account_key(&account_id);
    let own_channel = (account_h, [0x11; 16]);
    store_frame(&h, &account_id, own_channel);
    let other_channel = ([0xEE; 16], [0x11; 16]);
    for channel in [own_channel, other_channel] {
        h.state
            .relay
            .publish(channel, crate::relay::RelayFrame::opaque(0, vec![1]));
    }
    let blob = h.upload(b"attachment").await;
    h.start_upload(b"abandoned").await;
    assert!(h.area(Area::Pending).exists() && h.area(Area::Committed).exists());

    let res = h
        .send(Method::POST, "/api/v1/accounts/me/delete/initiate", None)
        .await;
    let phrase = res.json()["confirm_phrase"].as_str().unwrap().to_owned();
    let res = h
        .send(
            Method::DELETE,
            "/api/v1/accounts/me",
            Some(serde_json::json!({ "confirm_phrase": phrase })),
        )
        .await;
    res.assert_status(StatusCode::ACCEPTED);
    let erase_after = res.json()["erase_after_ms"].as_u64().unwrap();
    assert_eq!(erase_after, T0_MS + 30 * DAY_MS);

    h.at(erase_after - 1);
    assert_eq!(h.pass().await.accounts_erased, 0, "inside the grace period");
    assert_eq!(h.fetch(&blob).await, StatusCode::OK);
    assert_eq!(h.state.relay.retained_len(own_channel), 1);

    h.at(erase_after);
    let report = h.pass().await;
    assert_eq!(report.accounts_erased, 1);
    assert_eq!(report.failures, 0);
    assert_eq!(h.state.metrics.get("sunrise_account_delete_total"), 1);
    assert_eq!(
        h.state.relay.retained_len(own_channel),
        0,
        "the account's ring channel survived"
    );
    assert_eq!(h.state.relay.active_channels(), 1);
    assert_eq!(
        h.state.relay.retained_len(other_channel),
        1,
        "another account's channel went with it"
    );

    let conn = h.db().conn.lock();
    let by_id = |table: &str, column: &str, value: &str| -> i64 {
        conn.query_row(
            &format!("SELECT COUNT(*) FROM {table} WHERE {column} = ?1"),
            [value],
            |r| r.get(0),
        )
        .unwrap()
    };
    for table in [
        "accounts",
        "devices",
        "account_delete_tokens",
        "blob_tombstones",
        "committed_blobs",
    ] {
        assert_eq!(by_id(table, "account_id", &account_id), 0, "{table}");
    }
    for table in ["push_tokens", "device_cursors"] {
        assert_eq!(by_id(table, "device_id", &device_id), 0, "{table}");
    }
    for table in ["relay_frames", "relay_evicted", "relay_batches"] {
        let n: i64 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE account_h = ?1"),
                [&account_h[..]],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0, "{table}");
    }
    drop(conn);
    for area in [Area::Pending, Area::Committed] {
        let dir = account_dir(h.dir.path(), area, &account_id);
        assert!(!dir.exists(), "{} survived", dir.display());
    }
}

/// `POST /api/v1/blobs/told` as a signed device, and the relay's time.
async fn tell(
    h: &Harness,
    device: &(String, ed25519_dalek::SigningKey),
    as_of_ms: Option<u64>,
) -> u64 {
    let res = send_signed_with(
        &h.client,
        "POST",
        "/api/v1/blobs/told",
        &device.0,
        &device.1,
        Some(&serde_json::json!({ "as_of_ms": as_of_ms })),
        &[],
    )
    .await;
    res.assert_status(StatusCode::OK);
    res.json()["now_ms"].as_u64().unwrap()
}

/// **GC, one condition at a time**, on the injected clock: a removed blob is
/// kept and readable for its 30 days, and after them until a device asks again
/// with every other one having said since that it told of all it restored. An
/// hour later it goes, and what is
/// asked of it from then on is answered as gone.
#[tokio::test]
async fn a_removed_blob_waits_for_its_period_and_its_quorum() {
    let h = Harness::new();
    let deleter = register_device(&h.client, 1, "phone", None).await;
    let peer = register_device(&h.client, 2, "laptop", None).await;
    let blob = h.upload(b"to be detached").await;
    declare(&h, &peer, 5).await;
    declare(&h, &deleter, 0).await;
    let ask = || async {
        let res = send_signed_with(
            &h.client,
            "DELETE",
            &format!("/api/v1/blobs/{blob}"),
            &deleter.0,
            &deleter.1,
            Some(&removal(5)),
            &[],
        )
        .await;
        res.assert_status(StatusCode::ACCEPTED);
        res.json()
    };
    let answer = |ends_in: u64, held: bool, collected: bool| {
        serde_json::json!({
            "period_ends_in_ms": ends_in, "held": held, "collected": collected,
        })
    };
    assert_eq!(ask().await, answer(30 * DAY_MS, true, false));

    let end = T0_MS + 30 * DAY_MS;
    h.at(end - 1);
    assert_eq!(ask().await, answer(1, true, false));
    h.at(end + DAY_MS);
    assert_eq!(h.pass().await.blobs_collected, 0, "nobody asked again");
    assert_eq!(ask().await, answer(0, true, false));
    h.at(end + 2 * DAY_MS);
    assert_eq!(
        h.pass().await.blobs_collected,
        0,
        "the peer may hold a restore it made before the period ended"
    );
    assert_eq!(h.fetch(&blob).await, StatusCode::OK);

    declare(&h, &peer, 5).await;
    ask().await;
    h.at(end + 2 * DAY_MS + HOUR_MS);
    assert_eq!(
        h.pass().await.blobs_collected,
        0,
        "it was cut off before it could say so"
    );
    h.at(end + 2 * DAY_MS);
    let now_ms = tell(&h, &peer, None).await;
    ask().await;
    assert_eq!(now_ms, end + 2 * DAY_MS);
    // A time ahead of the relay's own is one it never gave out.
    tell(&h, &peer, Some(now_ms + DAY_MS)).await;
    ask().await;
    assert_eq!(h.pass().await.blobs_collected, 0, "a restore may be coming");
    h.at(end + 2 * DAY_MS + HOUR_MS);
    let dry = maintenance::run(&h.state, h.clock.now_ms(), true)
        .await
        .unwrap();
    assert_eq!(dry.blobs_collected, 1);
    assert_eq!(h.fetch(&blob).await, StatusCode::OK, "a dry run");
    assert_eq!(h.pass().await.blobs_collected, 1);
    assert_eq!(h.fetch(&blob).await, StatusCode::NOT_FOUND);
    assert_eq!(h.state.metrics.get("sunrise_blob_gc_deleted_total"), 1);
    assert_eq!(h.pass().await.blobs_collected, 0, "collected once");
    assert_eq!(ask().await, answer(0, false, true));
    assert_eq!(h.db().stats().unwrap().blob_tombstones, 0);
}

/// Re-uploading removed ciphertext brings the attachment back, before it was
/// collected and after. A blob that was never here can be removed too, since
/// its uploader may be on the way, and the answer says it is not held.
#[tokio::test]
async fn a_reupload_calls_the_removal_off() {
    let h = Harness::new();
    let blob = h.upload(b"same bytes").await;
    h.remove(&blob, 1).await.assert_status(StatusCode::ACCEPTED);
    assert_eq!(h.db().stats().unwrap().blob_tombstones, 1);
    assert_eq!(h.upload(b"same bytes").await, blob);
    assert_eq!(h.db().stats().unwrap().blob_tombstones, 0);
    assert_eq!(h.collect(&blob).await.blobs_collected, 1);
    assert_eq!(h.upload(b"same bytes").await, blob);
    assert_eq!(h.fetch(&blob).await, StatusCode::OK);

    let unknown = h.remove(&format!("blb_{}", "0".repeat(32)), 1).await;
    unknown.assert_status(StatusCode::ACCEPTED);
    let said = unknown.json();
    assert_eq!(
        (&said["held"], &said["collected"]),
        (&false.into(), &false.into())
    );
}

/// While a pass is deleting a blob, an upload of the same bytes waits: written
/// now, they would go with the old ones.
#[tokio::test]
async fn an_upload_waits_for_the_pass_deleting_the_same_bytes() {
    let h = Harness::new();
    let blob = h.upload(b"same bytes").await;
    let key: [u8; 16] = hex::decode(blob.trim_start_matches("blb_"))
        .unwrap()
        .try_into()
        .unwrap();
    h.remove(&blob, 1).await.assert_status(StatusCode::ACCEPTED);
    h.at(T0_MS + 60 * DAY_MS);
    h.remove(&blob, 1).await.assert_status(StatusCode::ACCEPTED);
    let now = h.clock.now_ms();
    assert!(h
        .db()
        .claim_blob(&h.account_id(), &key, now, now, 0)
        .unwrap());

    let upload_id = h.start_upload(b"same bytes").await;
    let finalize = || async {
        let hash = hex::encode(blake3::hash(b"same bytes").as_bytes());
        h.send(
            Method::POST,
            "/api/v1/blobs/finalize",
            Some(serde_json::json!({
                "upload_id": upload_id, "content_hash": hash, "chunk_hashes": [hash],
            })),
        )
        .await
    };
    finalize()
        .await
        .assert_status(StatusCode::SERVICE_UNAVAILABLE);
    h.db().blob_collected(&h.account_id(), &key, now).unwrap();
    finalize().await.assert_status(StatusCode::OK);
    assert_eq!(h.fetch(&blob).await, StatusCode::OK);
}

/// **The bytes at rest follow the blobs a reader can have.** A finalize grows
/// `sunrise_blob_storage_bytes` by the blob's size, the same bytes finalized
/// again do not grow it twice, and the blob's collection shrinks it by the
/// same amount.
#[tokio::test]
async fn the_storage_gauge_grows_on_finalize_and_shrinks_on_collection() {
    let h = Harness::new();
    let storage = "sunrise_blob_storage_bytes";
    assert_eq!(h.scraped(storage).await.as_deref(), Some("0"));

    let kept = h.upload(b"twelve bytes").await;
    assert_eq!(h.scraped(storage).await.as_deref(), Some("12"));
    let blob = h.upload(b"seven b").await;
    assert_eq!(h.upload(b"seven b").await, blob);
    assert_eq!(h.scraped(storage).await.as_deref(), Some("19"));

    h.remove(&blob, 1).await.assert_status(StatusCode::ACCEPTED);
    assert_eq!(
        h.scraped(storage).await.as_deref(),
        Some("19"),
        "a removed blob is still at rest, and still readable"
    );
    assert_eq!(h.collect(&blob).await.blobs_collected, 1);
    assert_eq!(h.fetch(&blob).await, StatusCode::NOT_FOUND);
    assert_eq!(h.scraped(storage).await.as_deref(), Some("12"));
    assert_eq!(h.fetch(&kept).await, StatusCode::OK);
}

/// **A blob the ledger does not know is backfilled from its manifest** by the
/// next pass: a blob committed before the ledger existed, or one whose
/// finalize stopped between its manifest and its row, both look like this.
#[tokio::test]
async fn the_pass_backfills_a_readable_blob_the_ledger_does_not_hold() {
    let h = Harness::new();
    let blob = h.upload(b"from before the ledger").await;
    let key: [u8; 16] = hex::decode(blob.trim_start_matches("blb_"))
        .unwrap()
        .try_into()
        .unwrap();
    h.db().forget_blob(&h.account_id(), &key).unwrap();
    assert_eq!(
        h.scraped("sunrise_blob_storage_bytes").await.as_deref(),
        Some("0")
    );

    let report = h.pass().await;
    assert_eq!(report.failures, 0, "{report:?}");
    assert_eq!(
        h.scraped("sunrise_blob_storage_bytes").await.as_deref(),
        Some("22")
    );
    h.pass().await;
    assert_eq!(
        h.scraped("sunrise_blob_storage_bytes").await.as_deref(),
        Some("22"),
        "backfilled once"
    );
}

/// **An upload's duration runs from its `init` to its `finalize`**, on the
/// injected clock: one sample per finalize, of the time between the two.
#[tokio::test]
async fn a_finalize_observes_the_time_since_its_init() {
    let h = Harness::new();
    let bytes = b"timed";
    let upload_id = h.start_upload(bytes).await;
    h.at(T0_MS + 2_500);
    let hash = hex::encode(blake3::hash(bytes).as_bytes());
    h.send(
        Method::POST,
        "/api/v1/blobs/finalize",
        Some(serde_json::json!({
            "upload_id": upload_id,
            "content_hash": hash,
            "chunk_hashes": [hash],
        })),
    )
    .await
    .assert_status(StatusCode::OK);

    let name = "sunrise_blob_upload_duration_seconds";
    assert_eq!(h.state.metrics.histogram_count(name, &[]), 1);
    assert_eq!(
        h.scraped(&format!("{name}_sum")).await.as_deref(),
        Some("2.5")
    );
    assert_eq!(
        h.scraped(&format!("{name}_bucket{{le=\"2.5\"}}"))
            .await
            .as_deref(),
        Some("1"),
        "2.5 s falls in the 2.5 s transfer bucket"
    );
}

/// **An abandoned upload is swept once untouched past its TTL**, and one
/// still inside it is not. The TTL is measured from the newest file in the
/// upload, read off the disk, against the pass's clock.
#[tokio::test]
async fn an_abandoned_upload_is_swept_after_its_ttl() {
    let h = Harness::new();
    let committed = h.upload(b"keep me").await;
    h.start_upload(b"half done").await;
    let pending = h.area(Area::Pending);
    let newest = newest_ms(&pending);
    let ttl = 24 * 60 * 60 * 1000;

    let kept = maintenance::run(&h.state, newest + ttl, false)
        .await
        .unwrap();
    assert_eq!(kept.uploads_swept, 0);
    assert_eq!(std::fs::read_dir(&pending).unwrap().count(), 1);

    let dry = maintenance::run(&h.state, newest + ttl + 1, true)
        .await
        .unwrap();
    assert_eq!((dry.dry_run, dry.uploads_swept), (true, 1));
    assert_eq!(
        std::fs::read_dir(&pending).unwrap().count(),
        1,
        "a dry run deletes nothing"
    );

    let swept = maintenance::run(&h.state, newest + ttl + 1, false)
        .await
        .unwrap();
    assert_eq!(swept.uploads_swept, 1);
    assert_eq!(
        swept.orphans_swept, 0,
        "the account's own directories are not orphans"
    );
    assert_eq!(std::fs::read_dir(&pending).unwrap().count(), 0);
    assert_eq!(h.fetch(&committed).await, StatusCode::OK);
}

/// A clean pass is recorded and scraped. A dry run did no maintenance, and one
/// that left an item behind is not a success: an erasure that fails every time
/// has to age the gauge the alert watches.
#[cfg(unix)]
#[tokio::test]
async fn only_a_clean_pass_moves_the_last_success() {
    use std::os::unix::fs::PermissionsExt as _;
    const LAST: &str = "sunrise_maintenance_last_success_timestamp_seconds";
    let h = Harness::new();
    maintenance::run(&h.state, T0_MS, true).await.unwrap();
    assert_eq!(h.scraped(LAST).await, None, "a dry run is not a pass");
    assert_eq!(h.pass().await.failures, 0);
    let first = h.scraped(LAST).await;
    assert_eq!(first.as_deref(), Some("1800000000"));
    assert!(h
        .scraped("sunrise_maintenance_last_duration_seconds")
        .await
        .is_some());

    let orphan = h.dir.path().join("committed").join("cd".repeat(16));
    let locked = orphan.join("aa");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::write(locked.join("0"), "chunk").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
    h.at(T0_MS + DAY_MS);
    let stale = newest_ms(&orphan) + 25 * 60 * 60 * 1000;
    let report = maintenance::run(&h.state, stale, false).await.unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(report.failures, 1);
    assert_eq!(h.scraped(LAST).await, first);
}

/// `admin backup` is another process: what it leaves in the database is what
/// the relay's scrape reports, and there is no series before the first.
#[tokio::test]
async fn the_last_backup_reaches_the_scrape() {
    const LAST: &str = "sunrise_backup_last_success_timestamp_seconds";
    let h = Harness::new();
    assert_eq!(h.scraped(LAST).await, None);
    h.db()
        .record_backup(&crate::store::LastBackup {
            finished_at_ms: T0_MS,
            duration_ms: 1_500,
        })
        .unwrap();
    assert_eq!(h.scraped(LAST).await.as_deref(), Some("1800000000"));
    assert_eq!(
        h.scraped("sunrise_backup_last_duration_seconds")
            .await
            .as_deref(),
        Some("1.5")
    );
}

/// Directories left by an account that no longer exists — a crash between an
/// erasure's commit and its file deletion — are swept once stale.
#[tokio::test]
async fn an_orphaned_account_directory_is_swept() {
    let h = Harness::new();
    h.upload(b"keep me").await;
    let orphan = h.dir.path().join("committed").join("ab".repeat(16));
    std::fs::create_dir_all(orphan.join("manifests")).unwrap();
    let newest = newest_ms(&orphan);

    let report = maintenance::run(&h.state, newest + 25 * 60 * 60 * 1000, false)
        .await
        .unwrap();
    assert_eq!(report.orphans_swept, 1);
    assert!(!orphan.exists());
    assert!(h.area(Area::Committed).exists());
}

/// A stale directory whose name is 32 uppercase hex characters is not one the
/// backend could have written, which only writes lowercase, so the sweep
/// leaves it in place rather than decoding it as an account.
#[tokio::test]
async fn an_uppercase_account_directory_is_not_swept() {
    let h = Harness::new();
    h.upload(b"keep me").await;
    let foreign = h.dir.path().join("committed").join("AB".repeat(16));
    std::fs::create_dir_all(foreign.join("manifests")).unwrap();
    let newest = newest_ms(&foreign);

    let report = maintenance::run(&h.state, newest + 25 * 60 * 60 * 1000, false)
        .await
        .unwrap();
    assert_eq!(report.orphans_swept, 0);
    assert_eq!(report.failures, 0);
    assert!(foreign.exists(), "an uppercase-named directory was swept");
}

/// An account tree goes manifests first, so a removal that stops part-way
/// never leaves a manifest naming chunks already gone: a chunk directory that
/// cannot be emptied stops it, and the manifests are already removed.
#[cfg(unix)]
#[tokio::test]
async fn an_account_tree_loses_its_manifests_before_its_chunks() {
    use std::os::unix::fs::PermissionsExt as _;
    let h = Harness::new();
    let orphan = h.dir.path().join("committed").join("cd".repeat(16));
    std::fs::create_dir_all(orphan.join("manifests")).unwrap();
    std::fs::write(orphan.join("manifests").join("ab".repeat(16)), "1 7").unwrap();
    // Sorted before and after `manifests`, so a listing order cannot help.
    let mut locked = Vec::new();
    for name in ["aa", "zz"] {
        let dir = orphan.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("0"), "chunk").unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        locked.push(dir);
    }
    let newest = newest_ms(&orphan);

    let report = maintenance::run(&h.state, newest + 25 * 60 * 60 * 1000, false)
        .await
        .unwrap();
    for dir in &locked {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    assert_eq!(report.orphans_swept, 0);
    assert_eq!(report.failures, 1);
    assert!(!orphan.join("manifests").exists());
    assert!(locked.iter().all(|d| d.join("0").exists()));
}

/// Under a blob root the operator did not name, a stale orphan-shaped
/// directory is left in place: the sweep only runs under a root the config
/// sets. The state's root is redirected to a directory the test plants the
/// orphan in, while the config still names none.
#[tokio::test]
async fn the_orphan_sweep_skips_an_unnamed_root() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = ServerState::with_clock(
        ServerConfig::default(),
        Arc::new(TestClock(AtomicU64::new(T0_MS))),
    );
    assert!(state.config.blob_root.is_none());
    state.blobs = Arc::new(FsBlobs::new(dir.path()));
    let orphan = dir.path().join("committed").join("ab".repeat(16));
    std::fs::create_dir_all(orphan.join("manifests")).unwrap();
    let newest = newest_ms(&orphan);

    let report = maintenance::run(&state, newest + 25 * 60 * 60 * 1000, false)
        .await
        .unwrap();
    assert_eq!(report.orphans_swept, 0);
    assert_eq!(report.failures, 0);
    assert!(orphan.exists(), "an orphan under an unnamed root was swept");
}

/// A signed subscribe records the device's cursors; an unsigned one has no
/// device to record them against and records nothing.
#[tokio::test]
async fn a_signed_subscribe_records_the_devices_cursors() {
    let h = Harness::new();
    let device = register_device(&h.client, 3, "phone", None).await;
    declare(&h, &device, 9).await;
    let rows: Vec<(Vec<u8>, i64, i64)> = {
        let conn = h.db().conn.lock();
        let mut stmt = conn
            .prepare(
                "SELECT origin_device, applied_seq, reported_at_ms FROM device_cursors
                 WHERE device_id = ?1",
            )
            .unwrap();
        stmt.query_map([&device.0], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(
        rows,
        vec![(vec![0x22; 16], 9, i64::try_from(T0_MS).unwrap())]
    );
}

fn newest_ms(path: &Path) -> u64 {
    let own = std::fs::metadata(path)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let own = u64::try_from(own).unwrap();
    if !path.is_dir() {
        return own;
    }
    std::fs::read_dir(path)
        .unwrap()
        .map(|e| newest_ms(&e.unwrap().path()))
        .fold(own, u64::max)
}
