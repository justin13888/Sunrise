//! Server config: the value the server runs on, and where it comes from.
//!
//! Two halves that share nothing but [`ServerConfig`]. `model` is the value
//! type, its defaults and the safety rules it is checked against — pure, which
//! is why those rules are testable without a filesystem. `file` builds one from
//! the outside world: the TOML tables, the candidate paths, the `-c`/`--config`
//! arguments and `$SUNRISE_CONFIG`. `error` holds what each refuses with. `file` is the only code in the crate that reads
//! `std::env` or the config filesystem, and nothing in `model` knows either
//! exists.

mod blobs;
mod error;
mod file;
mod limits;
mod model;
mod observability;
mod push;
mod storage;

pub use blobs::{BlobBackendKind, BlobsConfig, BlobsConfigError};
pub use error::{ConfigError, LoadError};
pub use file::{
    load, resolve_candidate, AuthTable, Candidate, FileConfig, ServerTable, ENV_CONFIG,
    IMPLICIT_CONFIG_PATHS,
};
pub use limits::LimitsConfig;
pub use model::{Retention, ServerConfig};
pub use observability::{ObservabilityConfig, ObservabilityError};
pub use push::{ApnsConfig, ApnsEnvironment, PushConfig};
pub use storage::{BackendConfig, BackendError, StorageBackend, StorageTable};

pub(crate) use model::binds_loopback;
