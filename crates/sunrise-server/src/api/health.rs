//! `GET /api/v1/health` — liveness — and `GET /ready` — readiness.
//!
//! Two routes on two listeners. Liveness reads nothing and is public.
//! Readiness writes to the blob store and queries the database on every call,
//! so it is mounted only on the operator listener
//! ([`crate::api::operator_router`]): served beside the API it was an
//! unauthenticated way to make the relay do work, which each proxy in front
//! had to remember to filter.

use crate::blob::BlobBackend;
use crate::state::ServerState;
use crate::store::MetadataStore;
use kynos::di::inject::Inject;
use kynos::extract::body::json::Json;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

/// How long the store gets to answer `SELECT 1`, per `api.md`.
const STORE_DEADLINE: Duration = Duration::from_secs(2);

/// How long the blob root gets to take a probe write and its removal.
const BLOB_DEADLINE: Duration = Duration::from_secs(5);

/// Liveness response.
///
/// `Deserialize` is here for the generated client, not for the server: spargen
/// reads this shape out of the document and the client decodes into it.
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
pub struct HealthResponse {
    /// Always `"ok"`: an answer at all is the news.
    pub status: String,
}

/// Readiness response.
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
pub struct ReadyResponse {
    /// `"ok"` when every check passed, `"unavailable"` when one failed.
    pub status: String,
    /// Each readiness check's outcome.
    pub checks: ReadinessChecks,
    /// The names of the checks that failed, in `checks`' order. Empty, and
    /// omitted, when every check passed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<String>,
}

/// What `GET /ready` checked, one member per check, `true` where it passed.
// One `bool` per check is the wire shape `api.md` documents and probes read,
// so the lint's suggestion of an enum or a bit set does not apply.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Serialize, Deserialize, kynos::Schema)]
pub struct ReadinessChecks {
    /// The server is not draining. `false` from the moment shutdown begins.
    pub accepting: bool,
    /// The store answered `SELECT 1` within 2 s.
    pub store: bool,
    /// The blob root took a probe write and its removal within 5 s.
    pub blob_root: bool,
    /// The filesystem holding the blob root has more than 5% of its blocks
    /// available to the relay, read within 5 s.
    pub disk: bool,
}

impl ReadinessChecks {
    fn failed(&self) -> Vec<String> {
        [
            ("accepting", self.accepting),
            ("store", self.store),
            ("blob_root", self.blob_root),
            ("disk", self.disk),
        ]
        .into_iter()
        .filter(|(_, ok)| !ok)
        .map(|(name, _)| name.to_owned())
        .collect()
    }
}

/// What `GET /ready` answers.
#[derive(Debug, kynos::Reply)]
pub enum ReadyReply {
    /// Every readiness check passed.
    #[reply(status = 200, description = "every readiness check passed")]
    Ok(ReadyResponse),
    /// A readiness check failed; `failed` names which.
    #[reply(
        status = 503,
        description = "a readiness check failed; `failed` names which"
    )]
    Unavailable(ReadyResponse),
}

/// Liveness probe.
///
/// Unauthenticated on purpose: a load balancer has no token.
///
/// It reads no state and always answers `200 {"status":"ok"}`: it answers "is
/// the process up", and a liveness probe that failed on a full disk would
/// restart a process that restarting cannot fix.
#[kynos::get("/api/v1/health", operation_id = "health")]
pub async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".to_owned(),
    })
}

/// Readiness probe, on the operator listener only.
///
/// `200` only when the server is not draining, the store answers within 2 s,
/// the blob root is writable within 5 s, and its filesystem has more than 5%
/// free, and otherwise `503` naming the failed checks.
#[kynos::get("/ready", operation_id = "ready")]
pub async fn ready(Inject(state): Inject<ServerState>) -> ReadyReply {
    let (store, blob_root, disk) = tokio::join!(
        probe_store(Arc::clone(&state.store)),
        probe_blob_root(Arc::clone(&state.blobs)),
        probe_disk(Arc::clone(&state.blobs)),
    );
    let checks = ReadinessChecks {
        accepting: !state.drain.is_draining(),
        store,
        blob_root,
        disk,
    };
    let failed = checks.failed();
    if failed.is_empty() {
        return ReadyReply::Ok(ReadyResponse {
            status: "ok".to_owned(),
            checks,
            failed,
        });
    }
    // A drain is expected and probed every few seconds; logging it would bury
    // the line that matters, which is a dependency failing while serving.
    if !(checks.store && checks.blob_root && checks.disk) {
        tracing::warn!(
            ev = "srv.health.unready",
            result = "failed",
            cause = %failed.join(","),
            "a readiness check failed"
        );
    }
    ReadyReply::Unavailable(ReadyResponse {
        status: "unavailable".to_owned(),
        checks,
        failed,
    })
}

/// The metadata store's own probe, within [`STORE_DEADLINE`].
///
/// On a blocking thread, because a probe may block for its whole deadline —
/// the SQLite store waits on its one connection's lock, so the failure this
/// can see is a wedged lock as much as a broken file — and that wait must not
/// hold an executor thread. The deadline is the store's to keep, so a wedged
/// store does not leave a blocking thread parked behind it for every probe.
async fn probe_store(store: Arc<dyn MetadataStore>) -> bool {
    let runtime = tokio::runtime::Handle::current();
    let probe =
        tokio::task::spawn_blocking(move || runtime.block_on(store.ping(STORE_DEADLINE)).is_ok());
    matches!(probe.await, Ok(true))
}

/// The blob backend's write-and-remove probe, within [`BLOB_DEADLINE`], on a
/// blocking thread for the same reason as [`probe_store`]. For the filesystem
/// backend that is a probe file under the blob root, created first, since a
/// root that cannot be created is exactly the condition a blob upload would
/// fail on.
async fn probe_blob_root(blobs: Arc<dyn BlobBackend>) -> bool {
    let runtime = tokio::runtime::Handle::current();
    let probe = tokio::task::spawn_blocking(move || runtime.block_on(blobs.probe()).is_ok());
    matches!(
        tokio::time::timeout(BLOB_DEADLINE, probe).await,
        Ok(Ok(true))
    )
}

/// Whether the blob root's filesystem has room, within [`BLOB_DEADLINE`], on
/// a blocking thread for the same reason as [`probe_store`]: `statvfs` on a
/// hung network mount does not return. A backend with no filesystem to read
/// passes; one whose reading fails does not, since a disk the relay cannot
/// stat is not one it can be sure of writing to.
async fn probe_disk(blobs: Arc<dyn BlobBackend>) -> bool {
    let runtime = tokio::runtime::Handle::current();
    let probe = tokio::task::spawn_blocking(move || runtime.block_on(blobs.disk_space()));
    match tokio::time::timeout(BLOB_DEADLINE, probe).await {
        Ok(Ok(Ok(space))) => space.is_none_or(crate::blob::DiskSpace::has_room),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use crate::api::testing::Client;
    use crate::state::ServerState;
    use crate::{ServerConfig, StaticVerifier, Subject};
    use kynos::http::{Method, StatusCode};
    use std::sync::Arc;

    /// A state whose blob root is a fresh, writable directory on a filesystem
    /// reporting half its space free, so a test that expects a ready relay
    /// does not depend on how full the disk it runs on is.
    fn ready_state(dir: &tempfile::TempDir) -> ServerState {
        let root = dir.path().join("blobs");
        let blobs = crate::blob::FsBlobs::new(&root).with_disk_space(|_| {
            Ok(Some(crate::blob::DiskSpace {
                available: 50,
                total: 100,
            }))
        });
        ServerState::new(ServerConfig {
            blob_root: Some(root),
            ..ServerConfig::default()
        })
        .with_blob_backend(Arc::new(blobs))
    }

    /// One relay's two surfaces: `/ready` goes to the operator's and every
    /// other path to the public one.
    struct Both {
        public: Client,
        operator: Client,
    }

    fn both(state: ServerState) -> Both {
        Both {
            operator: Client::operator(state.clone()),
            public: Client::from_state(state),
        }
    }

    impl Both {
        async fn send(
            &self,
            method: Method,
            path: &str,
            body: Option<&serde_json::Value>,
        ) -> crate::api::testing::Res {
            let client = if path == "/ready" {
                &self.operator
            } else {
                &self.public
            };
            client.send(method, path, body).await
        }
    }

    /// Nothing asserted what this route returns, only that the router had one.
    ///
    /// The body is one member and a load balancer branches on it, so a handler
    /// that started answering `{"status":"degraded"}` — or `{}` — would have
    /// failed no test here.
    #[tokio::test]
    async fn health_answers_ok() {
        let client = Client::new(ServerConfig::default());
        let res = client.send(Method::GET, "/api/v1/health", None).await;
        res.assert_status(StatusCode::OK);
        assert_eq!(res.json(), serde_json::json!({"status": "ok"}));
    }

    /// Unauthenticated on purpose: a load balancer has no token.
    ///
    /// Against a verifier that actually checks, because the default
    /// `NullVerifier` accepts an absent bearer and so cannot tell an open route
    /// from a closed one.
    #[tokio::test]
    async fn health_needs_no_credential() {
        let dir = tempfile::tempdir().unwrap();
        let state = ready_state(&dir).with_verifier(Arc::new(
            StaticVerifier::default().with("test", Subject::new("https://idp.example", "alice")),
        ));
        let client = Client::from_state(state);
        let res = client
            .send_as(Method::GET, "/api/v1/health", None, None)
            .await;
        res.assert_status(StatusCode::OK);
    }

    #[tokio::test]
    async fn ready_answers_ok_with_every_check_when_ready() {
        let dir = tempfile::tempdir().unwrap();
        let client = both(ready_state(&dir));
        let res = client.send(Method::GET, "/ready", None).await;
        res.assert_status(StatusCode::OK);
        assert_eq!(
            res.json(),
            serde_json::json!({
                "status": "ok",
                "checks": {"accepting": true, "store": true, "blob_root": true, "disk": true},
            })
        );
        // The probe cleans up after itself.
        let left: Vec<_> = std::fs::read_dir(dir.path().join("blobs"))
            .unwrap()
            .collect();
        assert!(left.is_empty(), "the probe file was left behind: {left:?}");
    }

    /// The public listener has no readiness on it, under either name: the
    /// query the route once took is not read, so it runs no check.
    #[tokio::test]
    async fn readiness_is_not_on_the_public_listener() {
        let state = ServerState::new(ServerConfig::default());
        state.drain.begin();
        let client = Client::from_state(state);
        client
            .send(Method::GET, "/ready", None)
            .await
            .assert_status(StatusCode::NOT_FOUND);
        let res = client
            .send(Method::GET, "/api/v1/health?deep=1", None)
            .await;
        res.assert_status(StatusCode::OK);
        assert_eq!(res.json(), serde_json::json!({"status": "ok"}));
    }

    #[tokio::test]
    async fn ready_answers_503_when_the_blob_root_cannot_be_written() {
        let dir = tempfile::tempdir().unwrap();
        // A root under a regular file cannot be created whoever runs the test,
        // root included, which a read-only permission bit would not ensure.
        let file = dir.path().join("not-a-dir");
        std::fs::write(&file, b"").unwrap();
        let root = file.join("blobs");
        // Half free, as in `ready_state`, so only the blob root fails however
        // full the disk running the test is.
        let blobs = crate::blob::FsBlobs::new(&root).with_disk_space(|_| {
            Ok(Some(crate::blob::DiskSpace {
                available: 50,
                total: 100,
            }))
        });
        let client = both(
            ServerState::new(ServerConfig {
                blob_root: Some(root),
                ..ServerConfig::default()
            })
            .with_blob_backend(Arc::new(blobs)),
        );
        let res = client.send(Method::GET, "/ready", None).await;
        res.assert_status(StatusCode::SERVICE_UNAVAILABLE);
        let body = res.json();
        assert_eq!(body["status"], serde_json::json!("unavailable"));
        assert_eq!(body["failed"], serde_json::json!(["blob_root"]));
        assert_eq!(body["checks"]["store"], serde_json::json!(true));

        // Liveness stays unconditional.
        let res = client.send(Method::GET, "/api/v1/health", None).await;
        res.assert_status(StatusCode::OK);
    }

    /// The store is wedged — its one connection held past the deadline — so
    /// `SELECT 1` cannot run in time.
    #[tokio::test]
    async fn ready_answers_503_when_the_store_does_not_answer_in_time() {
        let dir = tempfile::tempdir().unwrap();
        let state = ready_state(&dir);
        let store = Arc::clone(&state.store);
        let client = both(state);

        // Held on a thread of its own, so the guard never crosses an await.
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let _held = store.as_sqlite().expect("a SQLite store").conn.lock();
            locked_tx.send(()).unwrap();
            let _ = release_rx.recv();
        });
        locked_rx.recv().unwrap();
        let res = client.send(Method::GET, "/ready", None).await;
        release_tx.send(()).unwrap();
        holder.join().unwrap();
        res.assert_status(StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(res.json()["failed"], serde_json::json!(["store"]));

        let res = client.send(Method::GET, "/api/v1/health", None).await;
        res.assert_status(StatusCode::OK);
        let res = client.send(Method::GET, "/ready", None).await;
        res.assert_status(StatusCode::OK);
    }

    /// The probes go through the seams, so a backend that is not SQLite or
    /// not a filesystem is probed the same way, and one that does not answer
    /// is named.
    #[tokio::test]
    async fn ready_names_each_backend_that_does_not_answer() {
        let state = ServerState::new(ServerConfig::default())
            .with_metadata_store(Arc::new(crate::store::conformance::Unreachable::default()))
            .with_blob_backend(Arc::new(crate::blob::conformance::Unreachable));
        let client = both(state);
        let res = client.send(Method::GET, "/ready", None).await;
        res.assert_status(StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            res.json()["failed"],
            serde_json::json!(["store", "blob_root", "disk"])
        );
    }

    #[tokio::test]
    async fn ready_flips_to_503_once_the_drain_begins() {
        let dir = tempfile::tempdir().unwrap();
        let state = ready_state(&dir);
        let drain = state.drain.clone();
        let client = both(state);

        let res = client.send(Method::GET, "/ready", None).await;
        res.assert_status(StatusCode::OK);

        drain.begin();
        let res = client.send(Method::GET, "/ready", None).await;
        res.assert_status(StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(res.json()["failed"], serde_json::json!(["accepting"]));
        assert_eq!(res.json()["checks"]["accepting"], serde_json::json!(false));

        // A draining process is still alive.
        let res = client.send(Method::GET, "/api/v1/health", None).await;
        res.assert_status(StatusCode::OK);
    }

    /// A state over a writable blob root whose filesystem reports `read`.
    fn with_disk(
        dir: &tempfile::TempDir,
        read: fn(&std::path::Path) -> std::io::Result<Option<crate::blob::DiskSpace>>,
    ) -> Both {
        let blobs = crate::blob::FsBlobs::new(dir.path().join("blobs")).with_disk_space(read);
        both(ready_state(dir).with_blob_backend(Arc::new(blobs)))
    }

    /// 4% free, and exactly 5%, fail readiness and name only the disk;
    /// liveness does not look.
    #[tokio::test]
    async fn ready_answers_503_when_the_disk_has_5_percent_or_less_free() {
        let dir = tempfile::tempdir().unwrap();
        let reads: [fn(&std::path::Path) -> _; 2] = [
            |_| {
                Ok(Some(crate::blob::DiskSpace {
                    available: 4,
                    total: 100,
                }))
            },
            |_| {
                Ok(Some(crate::blob::DiskSpace {
                    available: 5,
                    total: 100,
                }))
            },
        ];
        for read in reads {
            let client = with_disk(&dir, read);
            let res = client.send(Method::GET, "/ready", None).await;
            res.assert_status(StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(res.json()["failed"], serde_json::json!(["disk"]));
            assert_eq!(res.json()["checks"]["blob_root"], serde_json::json!(true));

            // Liveness stays unconditional: a restart frees no disk.
            let res = client.send(Method::GET, "/api/v1/health", None).await;
            res.assert_status(StatusCode::OK);
        }
    }

    #[tokio::test]
    async fn ready_answers_ok_when_the_disk_has_more_than_5_percent_free() {
        let dir = tempfile::tempdir().unwrap();
        let client = with_disk(&dir, |_| {
            Ok(Some(crate::blob::DiskSpace {
                available: 6,
                total: 100,
            }))
        });
        let res = client.send(Method::GET, "/ready", None).await;
        res.assert_status(StatusCode::OK);
        assert_eq!(res.json()["checks"]["disk"], serde_json::json!(true));
    }

    /// A filesystem the relay cannot stat is not one it can count on.
    #[tokio::test]
    async fn ready_answers_503_when_the_disk_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let client = with_disk(&dir, |_| Err(std::io::Error::other("stale handle")));
        let res = client.send(Method::GET, "/ready", None).await;
        res.assert_status(StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(res.json()["failed"], serde_json::json!(["disk"]));
    }

    #[test]
    fn room_is_strictly_more_than_5_percent() {
        let space = |available, total| crate::blob::DiskSpace { available, total };
        assert!(!space(0, 100).has_room());
        assert!(!space(5, 100).has_room());
        assert!(space(51, 1000).has_room());
        assert!(space(100, 100).has_room());
        // No blocks reported is no ratio to fail on.
        assert!(space(0, 0).has_room());
        // Wide enough not to overflow.
        assert!(space(u64::MAX, u64::MAX).has_room());
        assert!(!space(u64::MAX / 20, u64::MAX).has_room());
    }

    /// The real reading, against the filesystem the test runs on: a root that
    /// does not exist yet is read at its nearest ancestor.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_filesystem_backend_reads_its_disk_before_the_root_exists() {
        use crate::blob::BlobBackend as _;
        let dir = tempfile::tempdir().unwrap();
        let blobs = crate::blob::FsBlobs::new(dir.path().join("not/yet/blobs"));
        let space = blobs
            .disk_space()
            .await
            .unwrap()
            .expect("a reading on unix");
        assert!(space.available <= space.total, "{space:?}");
    }
}
