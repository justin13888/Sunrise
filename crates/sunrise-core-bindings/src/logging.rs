//! [`init_logging`], the Apple apps' log file.
//!
//! The CLI and the relay install `sunrise-log` from their own `main`; an app
//! linking this library has no Rust `main`, so it calls [`init_logging`] as
//! the first thing it does at launch. That installs the same redacting
//! subscriber over a size-capped NDJSON file in the directory the app names
//! (`docs/10-cross-cutting/logging.md` §8), the panic hook that writes
//! `core.panic` before an abort, and one `app.start` record naming the build.

use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use sunrise_cbor::version::{CRYPTO_SUITE_V, DOC_SCHEMA_V, STORAGE_V, WIRE_PROTO_V};
use sunrise_log::writer::APP_KEEP;
use sunrise_log::{LogConfig, LogError, LogTarget};

use crate::build_info::BUILD_DESCRIBE;
use crate::error::BindingError;

/// The live log file's name in the directory [`init_logging`] is given. Its
/// rolled generations sit beside it as `sunrise.ndjson.1` to `.5`.
pub const LOG_FILE_NAME: &str = "sunrise.ndjson";

/// Whether [`init_logging`] has already run to completion in this process.
static STARTED: Mutex<bool> = Mutex::new(false);

/// Start logging to `log_dir`, once per process.
///
/// Installs the redacting subscriber over `log_dir/sunrise.ndjson`, rolled
/// at 16 MiB with five generations kept, and the panic hook; then writes
/// `app.start` with the app's version, build number and commit
/// (`app_version`, `app_build`, `app_commit`, as its Info.plist has them),
/// the core's commit and dirty flag, and the protocol and storage versions.
///
/// A second call is a no-op that succeeds: a scene or an extension that
/// calls it again changes nothing, and the first directory stays in use.
/// A call that failed (the directory could not be created) can be retried.
/// `SUNRISE_LOG` filters as it does for the CLI.
///
/// # Errors
/// [`BindingError::Logging`] if the log file cannot be opened. The app runs
/// on without a log; nothing else depends on one.
#[uniffi::export]
pub fn init_logging(
    log_dir: String,
    app_version: String,
    app_build: String,
    app_commit: String,
) -> Result<(), BindingError> {
    let mut started = STARTED.lock().unwrap_or_else(PoisonError::into_inner);
    if *started {
        return Ok(());
    }
    let path = PathBuf::from(log_dir).join(LOG_FILE_NAME);
    let target = LogTarget::File {
        path,
        keep: APP_KEEP,
    };
    match sunrise_log::init(LogConfig::from_env(target), BUILD_DESCRIBE) {
        // Something else in the process installed a subscriber first; it is
        // the one records go to, and the start line still belongs in it.
        Ok(()) | Err(LogError::AlreadyInitialized) => {}
        Err(e) => return Err(BindingError::Logging(e.to_string())),
    }
    *started = true;
    let proto = sunrise_log::ProtoVersions::new(WIRE_PROTO_V, DOC_SCHEMA_V, CRYPTO_SUITE_V);
    tracing::info!(
        ev = "app.start",
        app_v = %app_version,
        app_build = %app_build,
        app_commit = %app_commit,
        build = BUILD_DESCRIBE,
        storage_v = u64::from(STORAGE_V),
        wire_v = u64::from(proto.wire),
        doc_v = u64::from(proto.doc),
        crypto_v = u64::from(proto.crypto),
        "app starting"
    );
    Ok(())
}
