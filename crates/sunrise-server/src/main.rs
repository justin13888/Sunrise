//! `sunrise-server` self-host single-binary entrypoint.
//!
//! ```text
//! ./sunrise-server -c sunrise.toml
//! ```
//!
//! Self-host scope: the typed REST surface plus ADR-0023's SSE sync.
//! Configuration via TOML; defaults bind 127.0.0.1:8443.
//!
//! Logging is installed first, before anything that could want to log. A
//! server's output is something an ingest pipeline parses, so it is NDJSON on
//! stderr; `SUNRISE_LOG` tunes verbosity and `SUNRISE_LOG_FORMAT=pretty`
//! switches to a human line in dev builds. See
//! `docs/10-cross-cutting/logging.md` §10.

use std::process::ExitCode;
use std::sync::Arc;
use sunrise_cbor::version::{CRYPTO_SUITE_V, DOC_SCHEMA_V, WIRE_PROTO_V};
use sunrise_log::ProtoVersions;
use sunrise_server::healthcheck::Ask;
use sunrise_server::state::{ServerState, StartFailure};
use sunrise_server::store::{DataDirLock, LockError};
use sunrise_server::OidcVerifier;

/// `EX_CONFIG` from `sysexits.h`: the server was asked to run a configuration
/// it cannot honour. Distinct from a crash so a supervisor does not restart
/// into the same refusal forever.
const EX_CONFIG: u8 = 78;

/// `EX_UNAVAILABLE` from `sysexits.h`: the config is fine, and the storage it
/// names did not open — Postgres unreachable, the SQLite file unreadable, or
/// its data dir locked by another relay. Kept apart from [`EX_CONFIG`] so an
/// operator reads "fix the database or the volume", not "fix the config", and
/// a supervisor may restart it with a backoff: a later start can succeed.
const EX_UNAVAILABLE: u8 = 69;

/// Anything else that stops the server before or during serving.
const EX_FAILURE: u8 = 1;

/// Returns an [`ExitCode`] rather than a `Result` so the config refusals can
/// exit 78 and the storage failures 69. A `Result`-returning `main` reports
/// every error as 1, which would tell a supervisor to restart into the same
/// refusal forever.
#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.split_first() {
        Some((cmd, rest)) if cmd == "healthcheck" => healthcheck(rest).await,
        Some((cmd, rest)) if cmd == "admin" => admin(rest).await,
        _ => run(args).await,
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => ExitCode::from(code),
    }
}

/// `sunrise-server healthcheck [--deep] [-c <path>]`: probe the configured
/// listener and exit 0 if it answered `200`, 1 otherwise. Liveness on the main
/// listener, or readiness on `[server] operator_listen` with `--deep`.
///
/// Resolves the config exactly as the server does — `-c`, then
/// `$SUNRISE_CONFIG`, then the implicit paths — so it probes the address the
/// server bound. 1 for every failure, a config refusal included, because
/// Docker reads 0 as healthy, 1 as unhealthy, and reserves the rest.
///
/// The one line it writes goes to stderr as plain text rather than through the
/// NDJSON logger: its reader is `docker inspect`'s health log, not an ingest
/// pipeline, and a healthy probe says nothing.
#[allow(clippy::print_stderr)]
async fn healthcheck(args: &[String]) -> Result<(), u8> {
    let deep = args.iter().any(|a| a == "--deep");
    let rest: Vec<String> = args.iter().filter(|a| *a != "--deep").cloned().collect();
    let cfg = match sunrise_server::config::load(&rest) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("healthcheck: {e}");
            return Err(EX_FAILURE);
        }
    };
    let (bind, ask) = match (deep, cfg.operator_listen.as_deref()) {
        (false, _) => (cfg.bind.as_str(), Ask::Liveness),
        (true, Some(operator)) => (operator, Ask::Readiness),
        (true, None) => {
            eprintln!(
                "healthcheck: --deep asks the operator listener, and [server] operator_listen \
                 is not set"
            );
            return Err(EX_FAILURE);
        }
    };
    sunrise_server::healthcheck::probe(bind, ask)
        .await
        .map_err(|e| {
            eprintln!("healthcheck: {e}");
            EX_FAILURE
        })
}

/// `sunrise-server admin [-c <path>] [--json] <command>`: the operator CLI,
/// on the data dir directly. `sunrise_server::admin::cli` documents the
/// commands and why there is no admin socket.
///
/// Its output is the command's answer, for a person or a script, so it goes to
/// stdout as text or JSON rather than through the NDJSON logger.
async fn admin(args: &[String]) -> Result<(), u8> {
    let code = sunrise_server::admin::cli::run(
        args,
        &mut std::io::stdout().lock(),
        &mut std::io::stderr().lock(),
    )
    .await;
    if code == 0 {
        Ok(())
    } else {
        Err(code)
    }
}

/// Run the maintenance pass every `[storage] maintenance_interval_secs`, the
/// first one at startup.
///
/// On a blocking thread, because every step against the single-binary
/// backends is database or filesystem I/O that never yields, and one pass at a
/// time, because the next tick waits for this one to finish.
///
/// Only on the node that leads (ADR-0062 §5): a relay running as several nodes
/// over Postgres runs each pass on whichever node takes the maintenance lock,
/// and the rest skip it. A single process always leads. The leader also
/// forgets the shared rate cells that have refilled and collects expired and
/// idle sync sessions.
fn spawn_maintenance(state: ServerState) {
    let every = std::time::Duration::from_secs(state.config.maintenance_interval_secs);
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(every);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            let lead = match state.store.lead_maintenance().await {
                Ok(Some(lead)) => lead,
                Ok(None) => continue,
                Err(e) => {
                    tracing::warn!(
                        ev = "srv.maintenance.failed",
                        reason = "pass",
                        cause = %e,
                        "could not learn which node leads maintenance; retrying at the next interval"
                    );
                    continue;
                }
            };
            if let Err(e) = state.limiter.sweep(state.clock.now_ms()).await {
                tracing::warn!(
                    ev = "srv.maintenance.failed",
                    reason = "pass",
                    cause = %e,
                    "could not forget refilled rate cells; retrying at the next interval"
                );
            }
            // Establishment collects too, but a cluster nobody opens a session
            // on would otherwise keep its expired rows: this bounds them in
            // time (ADR-0062 §3). A failure is logged where it happened.
            let _ = state.sessions.collect(state.clock.now_ms()).await;
            run_pass(&state).await;
            drop(lead);
        }
    });
}

/// One maintenance pass, its failure logged.
async fn run_pass(state: &ServerState) {
    let state = state.clone();
    let runtime = tokio::runtime::Handle::current();
    let pass = tokio::task::spawn_blocking(move || {
        runtime.block_on(sunrise_server::admin::maintenance::run(
            &state,
            state.clock.now_ms(),
            false,
        ))
    })
    .await;
    match pass {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => tracing::warn!(
            ev = "srv.maintenance.failed",
            reason = "pass",
            cause = %e,
            "maintenance pass failed; retrying at the next interval"
        ),
        Err(e) => tracing::warn!(
            ev = "srv.maintenance.failed",
            reason = "pass",
            cause = %e,
            "maintenance pass did not complete; retrying at the next interval"
        ),
    }
}

/// Resolves on the first `SIGTERM` or `SIGINT`, then forces on the second.
///
/// Installed before the listener binds, so a signal that arrives during
/// startup is a shutdown rather than the default abrupt exit. The first signal
/// drains; the second sends on `force`, which abandons the drain.
fn shutdown_signals(
    force: tokio::sync::oneshot::Sender<()>,
) -> std::io::Result<impl std::future::Future<Output = ()> + Send + 'static> {
    let (first_tx, first_rx) = tokio::sync::oneshot::channel::<()>();
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut terminate = signal(SignalKind::terminate())?;
        tokio::spawn(async move {
            for tx in [first_tx, force] {
                tokio::select! {
                    _ = interrupt.recv() => {}
                    _ = terminate.recv() => {}
                }
                let _ = tx.send(());
            }
        });
    }
    #[cfg(not(unix))]
    tokio::spawn(async move {
        for tx in [first_tx, force] {
            let _ = tokio::signal::ctrl_c().await;
            let _ = tx.send(());
        }
    });
    Ok(async move {
        // A listener task that died without sending is not a request to stop.
        if first_rx.await.is_err() {
            std::future::pending::<()>().await;
        }
    })
}

/// Lock the data dir and open the storage `cfg` names. `Err(code)` has already
/// been logged: 69 for storage that did not open, 78 for a config refusal.
///
/// The lock comes first and is returned for the caller to hold while it
/// serves: one serving relay per SQLite data dir, because the live fan-out is
/// per process and a second relay on the same file would serve writes the
/// first one's streams never hear about. `store::lock` says why only SQLite is
/// locked.
///
/// `ServerState::open` installs the self-host `NullVerifier`, which maps every
/// caller to one synthetic account; `run` swaps in the OIDC verifier when the
/// config names an issuer, the only difference between self-host and managed
/// at this layer.
async fn open_storage(
    cfg: sunrise_server::config::ServerConfig,
) -> Result<(ServerState, Option<DataDirLock>), u8> {
    let unavailable = |err_code: &'static str, cause: &dyn std::fmt::Display| {
        tracing::error!(
            ev = "srv.start.store_unavailable",
            err_code,
            err_kind = "transient",
            retryable = true,
            cause = %cause,
            "cannot open the storage; refusing to start"
        );
        EX_UNAVAILABLE
    };
    let lock = DataDirLock::for_config(&cfg).map_err(|e| match e {
        LockError::Held { .. } => unavailable("STORE_LOCKED", &e),
        LockError::Io { .. } => unavailable("STORE_UNAVAILABLE", &e),
    })?;
    match ServerState::open(cfg).await {
        Ok(state) => {
            // A relay that forgets everything on exit is right for a test and
            // wrong for anything else, and nothing about it shows until the
            // first restart.
            if state.storage_kind() == "memory" {
                tracing::warn!(
                    ev = "srv.start.in_memory",
                    storage = state.storage_kind(),
                    blobs = state.blobs_kind(),
                    "no [storage] data_dir is configured: accounts, devices and the relay log \
                     are in memory and are lost when the process exits (with blobs = \
                     temporary, so are attachments); set data_dir to keep them"
                );
            }
            Ok((state, lock))
        }
        Err(e) if e.failure() == StartFailure::Storage => Err(unavailable("STORE_UNAVAILABLE", &e)),
        Err(e) => {
            tracing::error!(
                ev = "srv.start.refused",
                err_code = "CONFIG_INVALID",
                err_kind = "permanent",
                retryable = false,
                cause = %e,
                "refusing to start"
            );
            Err(EX_CONFIG)
        }
    }
}

/// The real entrypoint. `Err(code)` has already been logged.
async fn run(args: Vec<String>) -> Result<(), u8> {
    // First statement in the process: everything below this line can log, and
    // nothing above it needs to.
    // The one place in the workspace where `print_stderr` is the right call:
    // the failure being reported *is* the logger not existing, so there is no
    // other channel. Exiting silently would leave an operator with a bare
    // status code and nothing to read.
    #[allow(clippy::print_stderr)]
    if let Err(e) = sunrise_log::init_stderr(sunrise_server::state::BUILD_COMMIT) {
        eprintln!("cannot initialize logging: {e}");
        return Err(EX_FAILURE);
    }

    // Argument and config-file handling. A config that cannot be resolved is
    // fatal with EX_CONFIG (78) rather than a generic failure, because an
    // operator's supervisor distinguishes "misconfigured, do not restart me"
    // from "crashed, restart me".
    let cfg = match sunrise_server::config::load(&args) {
        Ok(cfg) => cfg,
        Err(e) => {
            tracing::error!(
                ev = "srv.start.refused",
                err_code = "CONFIG_INVALID",
                err_kind = "permanent",
                retryable = false,
                cause = %e,
                "refusing to start"
            );
            return Err(EX_CONFIG);
        }
    };
    let bind = cfg.bind.clone();
    // Held until `run` returns.
    let (mut state, _data_dir_lock) = open_storage(cfg).await?;
    if let Some(oidc) = OidcVerifier::from_server_state(&state) {
        state = state.with_verifier(Arc::new(oidc));
    }
    // Validating against the *installed* verifier is the point: binding a
    // single-tenant verifier to a non-loopback address publishes one shared
    // namespace to the network, so we refuse to start rather than serving and
    // leaking.
    let single_tenant = state.is_single_tenant();
    if let Err(e) = state.config.validate(single_tenant) {
        tracing::error!(
            ev = "srv.start.refused",
            err_code = "CONFIG_INVALID",
            err_kind = "permanent",
            retryable = false,
            cause = %e,
            "refusing to start"
        );
        return Err(EX_CONFIG);
    }

    // The protocol versions ride the startup line rather than every record —
    // see `sunrise_log::proto` for why that trade was made. Both binaries
    // report them through the same struct so the two startup records have the
    // same shape.
    let proto = ProtoVersions::new(WIRE_PROTO_V, DOC_SCHEMA_V, CRYPTO_SUITE_V);
    tracing::info!(
        ev = "srv.start",
        bind = %bind,
        mode = if single_tenant { "single_tenant" } else { "multi_tenant" },
        storage = state.storage_kind(),
        blobs = state.blobs_kind(),
        app_v = env!("CARGO_PKG_VERSION"),
        wire_v = u64::from(proto.wire),
        doc_v = u64::from(proto.doc),
        crypto_v = u64::from(proto.crypto),
        "sunrise-server listening"
    );
    if single_tenant {
        tracing::warn!(
            ev = "srv.start.single_tenant",
            mode = "single_tenant",
            "every connection maps to one account; loopback only, configure an OIDC issuer for multi-user use"
        );
    }
    // Once, here: an operator wondering why phones never wake reads it at the
    // top of the log rather than inferring it from silence.
    if state.push.provider().is_none() {
        tracing::info!(
            ev = "srv.push.disabled",
            "no [push] provider is configured; devices without an open stream sync on their own schedule"
        );
    }

    // Only with `[observability] endpoint` written: otherwise no exporter is built and
    // no batch thread starts. Built here rather than in `ServerState::try_new`
    // because the exporter sends on the runtime, and this is the first point
    // one is certain to exist.
    if let Some(export) = state
        .config
        .trace_export(sunrise_server::state::BUILD_COMMIT)
    {
        match sunrise_server::telemetry::Telemetry::otlp(&export, tokio::runtime::Handle::current())
        {
            Ok(telemetry) => state = state.with_telemetry(telemetry),
            Err(e) => {
                tracing::error!(
                    ev = "srv.start.refused",
                    err_code = "CONFIG_INVALID",
                    err_kind = "permanent",
                    retryable = false,
                    cause = %e,
                    "refusing to start"
                );
                return Err(EX_CONFIG);
            }
        }
    }

    spawn_maintenance(state.clone());
    let telemetry = state.telemetry.clone();
    let served = serve_until_signalled(state, &bind).await;
    // The spans of the drain itself are queued until here. The flush blocks
    // until the exporter answers or times out, so it runs off the runtime; a
    // failed flush is reported by the exporter's own log and loses only spans.
    // After a drain a second signal abandoned there is nothing to flush:
    // `serve_until_signalled` abandoned the exporter, and this returns at once.
    let _ = tokio::task::spawn_blocking(move || telemetry.shutdown()).await;
    served
}

/// Aborts the task it holds when dropped, on every return path.
struct AbortOnDrop(Option<tokio::task::JoinHandle<()>>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(task) = &self.0 {
            task.abort();
        }
    }
}

/// Serve readiness and `/metrics` on the `[server] operator_listen` listener
/// until aborted. A listener that fails terminally is logged and leaves the
/// main listener serving: the relay's clients do not depend on its scrapes.
fn spawn_operator_listener(
    state: ServerState,
    listener: tokio::net::TcpListener,
    addr: String,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if let Err(e) =
            sunrise_server::serve_operator_until(state, listener, std::future::pending()).await
        {
            tracing::error!(
                ev = "srv.stop.failed",
                err_kind = "permanent",
                bind = %addr,
                cause = %e,
                "the [server] operator_listen listener stopped"
            );
        }
    })
}

/// Bind `bind`, and `[server] operator_listen` when it is set, serve
/// until `SIGTERM`/`SIGINT`, and drain.
///
/// `srv.stop` is logged by `serve_until` once the drain ends, with what it
/// drained; only failures are reported here.
async fn serve_until_signalled(state: ServerState, bind: &str) -> Result<(), u8> {
    let (force_tx, mut force_rx) = tokio::sync::oneshot::channel::<()>();
    let shutdown = match shutdown_signals(force_tx) {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(
                ev = "srv.start.failed",
                bind = %bind,
                cause = %e,
                "cannot install the shutdown signal handlers"
            );
            return Err(EX_FAILURE);
        }
    };
    let listener = match tokio::net::TcpListener::bind(bind).await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!(ev = "srv.start.failed", bind = %bind, cause = %e, "cannot bind");
            return Err(EX_FAILURE);
        }
    };
    // Bound before either serves, so a port that is taken refuses the start
    // rather than leaving a relay running that nothing can probe or scrape.
    let operator = match state.config.operator_listen.clone() {
        None => None,
        Some(addr) => match tokio::net::TcpListener::bind(&addr).await {
            Ok(l) => Some(spawn_operator_listener(state.clone(), l, addr)),
            Err(e) => {
                tracing::error!(
                    ev = "srv.start.failed",
                    bind = %addr,
                    cause = %e,
                    "cannot bind the [server] operator_listen listener"
                );
                return Err(EX_FAILURE);
            }
        },
    };
    // Stopped once the main listener has drained, or abandoned it: its last
    // probes and scrapes see the drain.
    let _operator = AbortOnDrop(operator);
    let telemetry = state.telemetry.clone();
    let served = tokio::select! {
        served = sunrise_server::serve_until(state, listener, shutdown) => served,
        // A second signal: the operator wants it gone now. Dropping the server
        // future aborts its accept loops, and returning ends the runtime and
        // every connection with it.
        Ok(()) = &mut force_rx => {
            // Nor does it wait on the collector: abandoned, the exporter drops
            // its queue, the flush after the drain returns at once, and the
            // runtime's teardown dropping the last clone flushes nothing.
            telemetry.abandon();
            tracing::error!(
                ev = "srv.stop.failed",
                err_kind = "user",
                cause = "a second shutdown signal abandoned the drain",
                "server stopped"
            );
            return Err(EX_FAILURE);
        }
    };
    if let Err(e) = served {
        tracing::error!(
            ev = "srv.stop.failed",
            err_kind = "permanent",
            cause = %e,
            "server stopped"
        );
        return Err(EX_FAILURE);
    }
    Ok(())
}
