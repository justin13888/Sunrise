//! Shared server state, held as the kynos `Service`'s context.

use crate::auth::{Metered, NullVerifier, TokenVerifier};
use crate::blob::{BlobBackend, FsBlobs, S3Blobs};
use crate::config::{ServerConfig, StorageBackend};
use crate::metrics::Metrics;
use crate::relay::RelayHub;
use crate::store::{MetadataStore, Store, StoreError};
use std::sync::Arc;

/// Pluggable wall-clock; tests inject a fake.
pub trait Clock: Send + Sync + std::fmt::Debug {
    /// Current unix time in milliseconds.
    fn now_ms(&self) -> u64;
}

/// Production clock backed by `std::time::SystemTime`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        #[allow(clippy::disallowed_methods)]
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or(std::time::Duration::ZERO);
        u64::try_from(now.as_millis()).unwrap_or(u64::MAX)
    }
}

/// The build's commit, when the build was given one.
///
/// Read from `SUNRISE_BUILD_COMMIT` at compile time. A build that does not set
/// it reports `unknown`, which is honest and still one series. The trace
/// exporter's resource reports the same value.
pub const BUILD_COMMIT: &str = match option_env!("SUNRISE_BUILD_COMMIT") {
    Some(commit) => commit,
    None => "unknown",
};

/// The process constants `docs/06-server/metrics.md` §Process and build lists:
/// `sunrise_build_info` and `sunrise_start_time_seconds`.
///
/// Set once, here, because they are facts about the process rather than
/// anything that moves; every other gauge is sampled at scrape time.
fn process_metrics(metrics: &Metrics, now_ms: u64) {
    metrics.set_gauge(
        "sunrise_build_info",
        &[
            ("version", env!("CARGO_PKG_VERSION")),
            ("commit", BUILD_COMMIT),
        ],
        1.0,
    );
    // Exact to the millisecond until 2^53 ms, some 285,000 years out.
    #[allow(clippy::cast_precision_loss)]
    let started = now_ms as f64 / 1000.0;
    metrics.set_gauge("sunrise_start_time_seconds", &[], started);
}

/// The context `kynos` hands to every handler and observer on the built
/// `Service<ServerState>`.
#[derive(Debug, Clone)]
pub struct ServerState {
    /// Server configuration (immutable for the lifetime of the process).
    pub config: Arc<ServerConfig>,
    /// In-process relay hub for `OpBatch` fan-out.
    pub relay: RelayHub,
    /// Wall-clock source.
    pub clock: Arc<dyn Clock>,
    /// Token verifier used by authenticated routes.
    pub token_verifier: Arc<dyn TokenVerifier>,
    /// Accounts, devices, push tokens, cursors, tombstones, deletion tokens
    /// and the durable relay log: ADR-0062's `MetadataStore`. The SQLite
    /// [`Store`] unless [`ServerState::with_metadata_store`] replaced it.
    pub store: Arc<dyn MetadataStore>,
    /// Metric registry; cheap to clone.
    pub metrics: Metrics,
    /// Requests inside the handler stack right now, each held by the guard
    /// `api::observe::RequestMeter` keeps for the request's whole future.
    /// Sampled into `sunrise_http_in_flight_requests` at scrape time.
    pub in_flight: crate::metrics::Occupancy,
    /// Attachment ciphertext: ADR-0062's `BlobBackend`. The filesystem tree
    /// under `[storage] blob_root` unless [`ServerState::with_blob_backend`]
    /// replaced it.
    pub blobs: Arc<dyn BlobBackend>,
    /// Retention bounds for the durable relay op log.
    pub durable_caps: crate::relay_log::DurableCaps,
    /// Live sync sessions. Empty until `POST /sync/session` files one; held
    /// in-process unless [`ServerState::with_session_backend`] replaced it.
    pub sessions: crate::sync_session::SessionStore,
    /// Set once shutdown begins; readiness and the SSE streams watch it.
    pub drain: crate::drain::Drain,
    /// Rate-limit state: the per-address buckets the router's admission
    /// interceptor charges, and the per-device budgets the handlers charge.
    pub limiter: crate::api::ratelimit::Limiter,
    /// Wake-up pushes: who is online, and the provider for who is not.
    /// Disabled unless `[push]` configures a provider.
    pub push: crate::push::Dispatcher,
    /// The pairing rendezvous: live sessions keyed by `pair_id`, and the
    /// pair-attempt ledgers. In memory unless [`ServerState::on_postgres`]
    /// shared it through the database, so either half of a pairing may reach
    /// any node; a session lives five minutes.
    pub pairing: Arc<dyn crate::api::pairing::Rendezvous>,
    /// Trace export. Disabled unless `[observability]` is configured, and
    /// then the root of every traced operation; `docs/06-server/observability.md`
    /// §Tracing.
    pub telemetry: sunrise_telemetry::Telemetry,
    /// The private directory [`ServerState::blobs`] started under when the
    /// config resolves no blob root (an in-memory store with none named).
    /// Held so it outlives every clone of the state, and removed with the
    /// last one. Read only by [`ServerState::blobs_kind`]; holding it is the job.
    blob_scratch: Option<Arc<tempfile::TempDir>>,
}

/// Why [`ServerState::try_new`] could not build a state.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    /// The account store did not open.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The configured push provider could not be built.
    #[error(transparent)]
    Push(#[from] crate::push::PushSetupError),
    /// No blob root was configured or derivable, and the private temporary
    /// one could not be created.
    #[error("create a private blob root under the temp dir: {0}")]
    BlobRoot(#[source] std::io::Error),
    /// The Postgres backend did not open.
    #[error(transparent)]
    Postgres(#[from] crate::store::postgres::OpenError),
    /// A `[storage]` backend that cannot be opened as written.
    #[error(transparent)]
    Backend(#[from] crate::config::BackendError),
    /// The `[blobs]` object store: its keys or its credentials file.
    #[error(transparent)]
    Blobs(#[from] crate::blob::S3OpenError),
    /// A Postgres backend asked of a constructor that cannot connect to one.
    #[error("[storage] backend = \"postgres\" is opened by ServerState::open")]
    NeedsOpen,
}

/// Which kind of refusal a [`StartError`] is, which decides how the binary
/// exits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartFailure {
    /// The config asks for something the server will not or cannot do as
    /// written: a key file with the wrong mode, a database a newer release
    /// migrated, a key that does not open it. Starting again with the same
    /// config refuses again, so the binary exits 78 (`EX_CONFIG`).
    Config,
    /// The config is fine and the storage it names did not open: Postgres
    /// unreachable, the SQLite file unreadable or its disk failing. A later
    /// start can succeed, so the binary exits 69 (`EX_UNAVAILABLE`).
    Storage,
}

impl StartError {
    /// Whether this is the config's fault or the storage's.
    #[must_use]
    pub const fn failure(&self) -> StartFailure {
        use crate::store::postgres::OpenError;
        match self {
            Self::Store(e) => match e {
                StoreError::SchemaTooNew { .. }
                | StoreError::BusyTimeoutTooLong { .. }
                | StoreError::KeyFile { .. }
                | StoreError::KeyPermissions { .. }
                | StoreError::KeyInDataDir { .. }
                | StoreError::KeyConfig(_)
                | StoreError::KeyRequired { .. }
                | StoreError::WrongKey { .. } => StartFailure::Config,
                _ => StartFailure::Storage,
            },
            Self::Postgres(OpenError::Db(_)) | Self::BlobRoot(_) => StartFailure::Storage,
            Self::Postgres(_)
            | Self::Push(_)
            | Self::Backend(_)
            | Self::Blobs(_)
            | Self::NeedsOpen => StartFailure::Config,
        }
    }
}

impl ServerState {
    /// Wrap a [`ServerConfig`] with default production clock + empty relay.
    ///
    /// # Panics
    ///
    /// If the store at [`ServerConfig::sqlite_path`] cannot be opened, the
    /// `[push]` provider cannot be built, or a private blob root is needed and
    /// the temp dir refuses it. Use [`ServerState::try_new`] where that is a
    /// condition to report rather than a reason to abort; the binary
    /// entrypoint does. An in-memory store — the `sqlite_path: None` case
    /// every test takes — has only the temp dir to fail on.
    #[must_use]
    pub fn new(config: ServerConfig) -> Self {
        Self::try_new(config).expect("open account store")
    }

    /// Wrap a [`ServerConfig`], reporting a store that will not open or a
    /// push provider that cannot be built — an APNs key file others can read,
    /// say.
    ///
    /// SQLite only: a Postgres backend is reached over the network, which
    /// [`ServerState::open`] does.
    pub fn try_new(config: ServerConfig) -> Result<Self, StartError> {
        if config.backend.kind == StorageBackend::Postgres {
            return Err(StartError::NeedsOpen);
        }
        let key = config.sqlite_key()?;
        let store = Store::open_keyed(
            config.sqlite_path.as_deref(),
            config.sqlite_busy_timeout(),
            key.as_ref(),
        )?;
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let push = crate::push::from_config(&config.push, Arc::clone(&clock))?;
        Self::assemble(config, clock, Arc::new(store), push)
    }

    /// Wrap a [`ServerConfig`] on the backend its `[storage]` table chose.
    ///
    /// SQLite is [`ServerState::try_new`]. Postgres connects, migrates, and
    /// starts this node's listener on the cluster's relay notices; see
    /// [`ServerState::on_postgres`].
    ///
    /// # Errors
    /// Each refusal [`ServerState::try_new`] makes, or the Postgres backend's
    /// own: its files, its connection, a schema a newer release wrote. A
    /// `[storage]` table [`ServerConfig::validate_backend`] refuses is refused
    /// first, before any database is opened.
    pub async fn open(config: ServerConfig) -> Result<Self, StartError> {
        config.validate_backend()?;
        if config.backend.kind == StorageBackend::Sqlite {
            return Self::try_new(config);
        }
        let url_file = config
            .backend
            .postgres_url_file
            .clone()
            .ok_or(crate::config::BackendError::MissingUrlFile)?;
        let connect = crate::store::postgres::PgConnect::from_files(
            &url_file,
            config.backend.postgres_ca_file.as_deref(),
        )?;
        let store = crate::store::postgres::PgStore::open(connect).await?;
        Ok(Self::on_postgres(config, store, Arc::new(SystemClock))?.0)
    }

    /// A node of a relay running over the shared database `store` is: its
    /// metadata, sync sessions, pairing rendezvous and rate cells there, and
    /// its hub fed by a listener on the cluster's relay notices (ADR-0062).
    /// Returns the listener too, so a test can stop a node's feed as a crash
    /// would.
    ///
    /// Needs the runtime: the listener is a task on it.
    ///
    /// # Errors
    /// The push provider or the blob root, as [`ServerState::try_new`].
    pub fn on_postgres(
        config: ServerConfig,
        store: crate::store::postgres::PgStore,
        clock: Arc<dyn Clock>,
    ) -> Result<(Self, crate::store::postgres::PgFanout), StartError> {
        use crate::store::postgres::{PgFanout, PgLimiter, PgRendezvous, PgSessions};
        let push = crate::push::from_config(&config.push, Arc::clone(&clock))?;
        let mut state = Self::assemble(config, clock, Arc::new(store.clone()), push)?;
        store.measure_in(state.metrics.clone());
        let feed = PgFanout::spawn(store.clone(), state.relay.clone(), state.metrics.clone());
        state.relay = state.relay.with_feed(Arc::new(feed.clone()));
        state.sessions = crate::sync_session::SessionStore::with_backend(Arc::new(
            PgSessions::new(store.clone()),
        ));
        state.pairing = Arc::new(PgRendezvous::new(
            store.clone(),
            crate::api::pairing::PairLimits::from(&state.config.limits),
        ));
        state.limiter = crate::api::ratelimit::Limiter::new(Arc::new(PgLimiter::new(store)));
        Ok((state, feed))
    }

    fn assemble(
        config: ServerConfig,
        clock: Arc<dyn Clock>,
        store: Arc<dyn MetadataStore>,
        push: crate::push::Dispatcher,
    ) -> Result<Self, StartError> {
        // An issuer beside an explicit `require_device_sig = false` is the one
        // setting that leaves a multi-tenant relay accepting a bearer alone.
        // Announced here because every constructor -- the binary's `try_new`
        // and an embedding's alike -- passes through this function.
        if config.device_sig_explicitly_optional() {
            tracing::warn!(
                ev = "srv.start.device_sig_optional",
                "require_device_sig = false with an OIDC issuer: a request with no device \
                 binding is accepted on its bearer alone, and a revoked device that stops \
                 signing keeps writing"
            );
        }
        let (blobs, blob_scratch): (Arc<dyn BlobBackend>, _) = match config.blobs.backend {
            crate::config::BlobBackendKind::S3 => {
                (Arc::new(S3Blobs::from_config(&config.blobs)?), None)
            }
            // Never one fixed path in the shared temp dir: another user's
            // directory there refuses writes, and two servers would share a
            // tree.
            crate::config::BlobBackendKind::Filesystem => match config.resolved_blob_root() {
                Some(root) => (Arc::new(FsBlobs::new(root)), None),
                None => {
                    let dir = tempfile::Builder::new()
                        .prefix("sunrise-blobs-")
                        .tempdir()
                        .map_err(StartError::BlobRoot)?;
                    (Arc::new(FsBlobs::new(dir.path())), Some(Arc::new(dir)))
                }
            },
        };
        let pairing = crate::api::pairing::MemoryRendezvous::with_limits((&config.limits).into());
        let metrics = Metrics::new();
        process_metrics(&metrics, clock.now_ms());
        Ok(Self {
            config: Arc::new(config),
            relay: RelayHub::new(),
            clock,
            token_verifier: Arc::new(Metered::new(Arc::new(NullVerifier), metrics.clone())),
            store,
            in_flight: crate::metrics::Occupancy::new(),
            blobs: Arc::new(crate::blob::MeteredBlobs::new(blobs, metrics.clone())),
            metrics,
            durable_caps: crate::relay_log::DurableCaps::default(),
            sessions: crate::sync_session::SessionStore::new(),
            drain: crate::drain::Drain::new(),
            limiter: crate::api::ratelimit::Limiter::default(),
            push,
            pairing: Arc::new(pairing),
            telemetry: sunrise_telemetry::Telemetry::disabled(),
            blob_scratch,
        })
    }

    /// Trace through `telemetry`.
    ///
    /// The binary installs the OTLP exporter `[observability]` describes here,
    /// once a runtime exists to send on; a test installs an in-memory one.
    #[must_use]
    pub fn with_telemetry(mut self, telemetry: sunrise_telemetry::Telemetry) -> Self {
        self.telemetry = telemetry;
        self
    }

    /// Deliver wake-ups through `provider`, with the documented bounds.
    ///
    /// For an embedding that brings its own provider, and for tests.
    #[must_use]
    pub fn with_push_provider(mut self, provider: Arc<dyn crate::push::PushProvider>) -> Self {
        self.push = crate::push::Dispatcher::new(provider);
        self
    }

    /// Replace the push dispatcher whole — tuned bounds, in tests.
    #[must_use]
    pub fn with_push(mut self, push: crate::push::Dispatcher) -> Self {
        self.push = push;
        self
    }

    /// Replace the durable log's retention bounds.
    ///
    /// Production uses the defaults. A test that has to reach *past* durable
    /// retention — where the gap report lives now that the in-memory ring no
    /// longer bounds history — cannot do so by publishing 256 MiB.
    #[must_use]
    pub const fn with_durable_caps(mut self, caps: crate::relay_log::DurableCaps) -> Self {
        self.durable_caps = caps;
        self
    }

    /// Whether the installed verifier is the single-tenant self-host one.
    ///
    /// Drives the startup refusal in `main` and the operator warning. Asking
    /// the verifier rather than tracking a separate flag keeps the two from
    /// drifting apart — the dangerous state is precisely "NullVerifier
    /// installed", not "some config field says self-host".
    #[must_use]
    pub fn is_single_tenant(&self) -> bool {
        self.token_verifier.is_single_tenant()
    }

    /// The metadata store the config chose, as the startup line names it:
    /// `sqlite` for a database file, `memory` for SQLite with no `data_dir`
    /// (everything is lost when the process exits), or `postgres`.
    #[must_use]
    pub fn storage_kind(&self) -> &'static str {
        match (self.config.backend.kind, &self.config.sqlite_path) {
            (StorageBackend::Postgres, _) => "postgres",
            (StorageBackend::Sqlite, Some(_)) => "sqlite",
            (StorageBackend::Sqlite, None) => "memory",
        }
    }

    /// Where attachment ciphertext lives, as the startup line names it:
    /// `filesystem` for a configured or derived blob root, `temporary` for the
    /// private directory an unconfigured one gets (removed when the process
    /// exits), or `s3`.
    #[must_use]
    pub fn blobs_kind(&self) -> &'static str {
        match self.config.blobs.backend {
            crate::config::BlobBackendKind::S3 => "s3",
            crate::config::BlobBackendKind::Filesystem if self.blob_scratch.is_some() => {
                "temporary"
            }
            crate::config::BlobBackendKind::Filesystem => "filesystem",
        }
    }

    /// Replace the relay's retained-ring bounds.
    ///
    /// Production uses the defaults. A test that has to reach *past* the ring —
    /// the eviction watermark and the cursor-gap report only exist beyond it —
    /// cannot do so by publishing 4096 frames, so the bounds are injectable.
    #[must_use]
    pub fn with_ring_caps(mut self, caps: crate::relay::RingCaps) -> Self {
        self.relay = RelayHub::with_caps(caps);
        self
    }

    /// Keep metadata in `store` instead of the SQLite database the config
    /// names.
    ///
    /// The seam ADR-0062 §1 puts Postgres behind; today an embedding's and a
    /// test's. The SQLite-only operator commands (`admin backup`, `rekey`,
    /// the doctor's database check) and the shutdown checkpoint find no
    /// SQLite store behind it and skip.
    #[must_use]
    pub fn with_metadata_store(mut self, store: Arc<dyn MetadataStore>) -> Self {
        self.store = store;
        self
    }

    /// Keep blobs in `blobs` instead of the filesystem tree under
    /// `[storage] blob_root`.
    ///
    /// The seam ADR-0062 §7 puts an object store behind; today an
    /// embedding's and a test's.
    #[must_use]
    pub fn with_blob_backend(mut self, blobs: Arc<dyn BlobBackend>) -> Self {
        self.blobs = Arc::new(crate::blob::MeteredBlobs::new(blobs, self.metrics.clone()));
        self
    }

    /// Keep live sessions in `backend` instead of the in-process map.
    ///
    /// The seam ADR-0062 §3 puts a shared table behind; today an embedding's
    /// and a test's.
    #[must_use]
    pub fn with_session_backend(
        mut self,
        backend: Arc<dyn crate::sync_session::SessionBackend>,
    ) -> Self {
        self.sessions = crate::sync_session::SessionStore::with_backend(backend);
        self
    }

    /// Replace the token verifier (production wiring, and tests).
    ///
    /// Installed behind [`Metered`], so every verification it answers is
    /// counted in `sunrise_auth_verify_total`.
    #[must_use]
    pub fn with_verifier(mut self, verifier: Arc<dyn TokenVerifier>) -> Self {
        self.token_verifier = Arc::new(Metered::new(verifier, self.metrics.clone()));
        self
    }

    /// Wrap a [`ServerConfig`] with a caller-supplied clock (used by tests).
    ///
    /// # Panics
    ///
    /// As [`ServerState::new`].
    #[must_use]
    pub fn with_clock(config: ServerConfig, clock: Arc<dyn Clock>) -> Self {
        let key = config.sqlite_key().expect("read the database key");
        let store = Store::open_keyed(
            config.sqlite_path.as_deref(),
            config.sqlite_busy_timeout(),
            key.as_ref(),
        )
        .expect("open account store");
        let push = crate::push::from_config(&config.push, Arc::clone(&clock))
            .expect("build push provider");
        Self::assemble(config, clock, Arc::new(store), push).expect("create the blob root")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The configured busy timeout is the one the connection runs with, on
    /// both constructors. Dropping it from either would fall back to the
    /// store's default and ignore the operator's setting in silence.
    #[test]
    fn the_configured_busy_timeout_reaches_the_connection() {
        let dir = tempfile::tempdir().unwrap();
        let config = || ServerConfig {
            sqlite_path: Some(dir.path().join("sunrise.db")),
            sqlite_busy_timeout_ms: 777,
            ..ServerConfig::default()
        };
        let busy = |state: &ServerState| -> i64 {
            state
                .store
                .as_sqlite()
                .expect("the configured store is SQLite")
                .conn
                .lock()
                .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
                .unwrap()
        };

        assert_eq!(busy(&ServerState::try_new(config()).unwrap()), 777);
        assert_eq!(
            busy(&ServerState::with_clock(config(), Arc::new(SystemClock))),
            777
        );
    }

    /// Turning the binding off beside an issuer is announced at startup, on
    /// every constructor, and nothing else is: silence and an explicit `true`
    /// are the default's own state, and `false` without an issuer restates the
    /// self-host one.
    #[test]
    fn an_explicitly_optional_binding_beside_an_issuer_is_announced() {
        let config = |issuer: bool, flag: Option<bool>| ServerConfig {
            oidc_issuer: issuer.then(|| "https://idp.example".to_owned()),
            oidc_client_id: issuer.then(|| "sunrise".to_owned()),
            require_device_sig: flag,
            ..ServerConfig::default()
        };
        let warned = |make: &dyn Fn() -> ServerState| {
            sunrise_log::test_util::events_emitted_by(|| drop(make()))
                .iter()
                .any(|ev| ev == "srv.start.device_sig_optional")
        };

        assert!(warned(
            &|| ServerState::try_new(config(true, Some(false))).unwrap()
        ));
        assert!(warned(&|| ServerState::with_clock(
            config(true, Some(false)),
            Arc::new(SystemClock)
        )));
        for (issuer, flag) in [
            (true, None),
            (true, Some(true)),
            (false, Some(false)),
            (false, None),
        ] {
            assert!(
                !warned(&|| ServerState::try_new(config(issuer, flag)).unwrap()),
                "issuer={issuer} flag={flag:?} weakens nothing"
            );
        }
    }

    /// A busy timeout SQLite cannot hold is refused by `try_new`, the path
    /// `main` maps to exit 78, rather than panicking inside rusqlite; the
    /// longest one SQLite can hold still opens.
    #[test]
    fn a_busy_timeout_sqlite_cannot_hold_is_refused_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let config = |ms: u64| ServerConfig {
            sqlite_path: Some(dir.path().join("sunrise.db")),
            sqlite_busy_timeout_ms: ms,
            ..ServerConfig::default()
        };
        let max = u64::from(i32::MAX.unsigned_abs());

        let refused = ServerState::try_new(config(max + 1));
        assert!(
            matches!(
                refused,
                Err(StartError::Store(StoreError::BusyTimeoutTooLong { ms, max: i32::MAX }))
                    if ms == u128::from(max + 1)
            ),
            "{:?}",
            refused.err()
        );
        assert!(
            !dir.path().join("sunrise.db").exists(),
            "a refused timeout creates no database"
        );
        assert!(ServerState::try_new(config(u64::MAX)).is_err());
        assert!(ServerState::try_new(config(max)).is_ok());
    }

    /// With no blob root and no database file, each state writes under a
    /// private directory of its own, never one fixed path two servers or two
    /// users on the machine would share, and the directory goes with the
    /// state's last clone. With a database file, blobs go beside it.
    #[tokio::test]
    async fn an_unconfigured_blob_root_is_private_to_the_state() {
        let a = ServerState::new(ServerConfig::default());
        let b = ServerState::new(ServerConfig::default());
        let (root_a, root_b) = (
            std::path::PathBuf::from(a.blobs.location()),
            std::path::PathBuf::from(b.blobs.location()),
        );
        assert_ne!(root_a, root_b);
        assert!(root_a.starts_with(std::env::temp_dir()));
        assert_ne!(root_a, std::env::temp_dir().join("sunrise-self-host-blobs"));
        a.blobs.probe().await.unwrap();
        assert!(root_a.is_dir());

        let clone = a.clone();
        drop(a);
        assert!(root_a.is_dir(), "a live clone keeps the directory");
        drop(clone);
        assert!(!root_a.exists(), "the last clone removes the directory");

        let dir = tempfile::tempdir().unwrap();
        let on_disk = ServerState::new(ServerConfig {
            sqlite_path: Some(dir.path().join("sunrise.db")),
            ..ServerConfig::default()
        });
        assert_eq!(
            on_disk.blobs.location(),
            dir.path().join("blobs").display().to_string()
        );
    }

    /// The startup line's `storage` and `blobs`: memory and a temporary blob
    /// tree with no `data_dir`, a SQLite file and a blob tree beside it with
    /// one.
    #[test]
    fn the_backends_are_named_as_the_config_resolved_them() {
        let memory = ServerState::new(ServerConfig::default());
        assert_eq!(
            (memory.storage_kind(), memory.blobs_kind()),
            ("memory", "temporary")
        );

        let dir = tempfile::tempdir().unwrap();
        let on_disk = ServerState::new(ServerConfig {
            sqlite_path: Some(dir.path().join("sunrise.db")),
            ..ServerConfig::default()
        });
        assert_eq!(
            (on_disk.storage_kind(), on_disk.blobs_kind()),
            ("sqlite", "filesystem")
        );
    }

    /// A refusal the same config would repeat is a config failure; storage
    /// that did not open is not.
    #[test]
    fn a_store_that_did_not_open_is_not_a_config_failure() {
        use crate::store::postgres::OpenError;

        let dir = tempfile::tempdir().unwrap();
        // A directory where the database file should be: SQLite cannot open it.
        let unopenable = ServerState::try_new(ServerConfig {
            sqlite_path: Some(dir.path().to_owned()),
            ..ServerConfig::default()
        })
        .unwrap_err();
        assert_eq!(
            unopenable.failure(),
            StartFailure::Storage,
            "{unopenable:?}"
        );
        assert_eq!(
            StartError::Postgres(OpenError::Db("connection refused".into())).failure(),
            StartFailure::Storage
        );

        let too_long = ServerState::try_new(ServerConfig {
            sqlite_path: Some(dir.path().join("sunrise.db")),
            sqlite_busy_timeout_ms: u64::MAX,
            ..ServerConfig::default()
        })
        .unwrap_err();
        assert_eq!(too_long.failure(), StartFailure::Config);
        assert_eq!(StartError::NeedsOpen.failure(), StartFailure::Config);
        assert_eq!(
            StartError::Postgres(OpenError::TlsWithoutCa).failure(),
            StartFailure::Config
        );
        assert_eq!(
            StartError::Store(StoreError::WrongKey {
                path: dir.path().join("sunrise.db")
            })
            .failure(),
            StartFailure::Config
        );
    }
}
