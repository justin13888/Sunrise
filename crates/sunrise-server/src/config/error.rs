//! Why the server will not start on a config: the file it could not get a value
//! from, and the value it will not run on.

#[cfg(doc)]
use super::ServerConfig;

/// Why a [`ServerConfig`] was rejected at startup.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ConfigError {
    /// `NullVerifier` maps every caller to one identity, so exposing it off
    /// loopback publishes one shared vault namespace to the network.
    #[error(
        "refusing to bind {bind}: the single-tenant self-host verifier is in use, which maps \
         every caller to the same account. Bind to loopback, or configure an OIDC issuer."
    )]
    SingleTenantOffLoopback {
        /// The offending bind address.
        bind: String,
    },
    /// A CORS entry that is not a usable origin.
    #[error(
        "allowed_origins entry {0:?} is not a scheme-qualified origin (e.g. https://app.example)"
    )]
    BadOrigin(String),
    /// Nonsensical body cap.
    #[error("max_body_bytes must be greater than zero")]
    ZeroBodyLimit,
    /// A drain deadline no drain can meet.
    #[error(
        "shutdown_grace_secs is zero: a drain of no length is always reported as timed out, so \
         every stop would log result = \"timed_out\" and exit 1 even with nothing in flight"
    )]
    ZeroShutdownGrace,
    /// An OIDC issuer without the client id that tokens must be audienced to.
    #[error(
        "oidc_issuer is set but oidc_client_id is not: without it there is no `aud` to check, \
         and any token the issuer minted for any relying party would be accepted here"
    )]
    MissingClientId,
    /// An issuer URL we will not fetch metadata from.
    #[error(
        "oidc_issuer {0:?} must be an https:// URL: a JWKS fetched over plaintext is a JWKS an \
         on-path attacker can replace"
    )]
    InsecureIssuer(String),
    /// A step-up window no authentication can ever satisfy.
    #[error(
        "recovery_max_auth_age_secs is zero: no `auth_time` can be inside a window of no width, \
         so GET /api/v1/accounts/me/recovery_blob would refuse every caller forever"
    )]
    ZeroRecoveryAuthAge,
    /// Device signatures demanded with no way to tell devices apart.
    #[error(
        "require_device_sig is set while the single-tenant self-host verifier is in use: every \
         caller maps to one account, so a device signature binds nothing"
    )]
    DeviceSigWithoutOidc,
    /// A rate limit of zero, which refuses everything it covers.
    #[error(
        "[limits] {0} is zero, which refuses every request it covers; raise it, or set \
         `enabled = false` to turn the limits off"
    )]
    ZeroLimit(&'static str),
    /// An `operator_listen` that is the main listener's address: two listeners
    /// cannot bind one address, and keeping readiness and metrics off the
    /// public one is what the second exists for.
    #[error(
        "[server] operator_listen {operator_listen:?} is the listen address {listen:?}; give the \
         operator listener its own port"
    )]
    OperatorListenIsListen {
        /// The `operator_listen` written.
        operator_listen: String,
        /// The main listener's address.
        listen: String,
    },
    /// A `[push.apns]` key that cannot be what Apple issued.
    #[error(
        "[push.apns] {0} is not a 10-character Apple identifier (uppercase letters and digits), \
         so every token minted with it would be refused by APNs"
    )]
    BadApnsId(&'static str),
    /// An empty `[push.apns] topic`.
    #[error("[push.apns] topic is empty; it must be the app's bundle id")]
    EmptyApnsTopic,
    /// A `[storage]` maintenance setting of zero that would destroy live work
    /// or spin.
    #[error(
        "[storage] {0} is zero: a pending-upload TTL of zero sweeps uploads still in flight, \
         and a maintenance interval of zero runs the pass in a busy loop"
    )]
    ZeroMaintenance(&'static str),
    /// An `[observability]` table the exporter cannot be built from.
    #[error(transparent)]
    Observability(#[from] super::observability::ObservabilityError),
    /// A `[storage]` backend that cannot be opened as written.
    #[error(transparent)]
    Backend(#[from] super::storage::BackendError),
    /// A `[blobs]` backend that cannot be opened as written.
    #[error(transparent)]
    Blobs(#[from] super::blobs::BlobsConfigError),
}

/// Why a config file could not be turned into a [`ServerConfig`].
///
/// Separate from [`ConfigError`](super::ConfigError), which is about a config
/// that parsed but does not describe a safe server. This one is about not
/// getting that far.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    /// A path was named explicitly — by `--config` or `$SUNRISE_CONFIG` — and
    /// could not be read. Deliberately fatal: an operator who names a file is
    /// telling us the defaults are wrong, so falling back to them would run a
    /// server they did not ask for.
    #[error("cannot read config file {path}: {cause}")]
    Unreadable {
        /// The path that was named.
        path: String,
        /// The underlying I/O failure.
        cause: String,
    },
    /// The file was read but is not valid TOML, or does not match the schema.
    #[error("invalid config file {path}: {cause}")]
    Invalid {
        /// The file that failed to parse.
        path: String,
        /// The parser's complaint.
        cause: String,
    },
    /// An argument was passed that the server does not understand.
    #[error(
        "unrecognized argument {arg:?}; usage: sunrise-server [healthcheck [--deep]] \
         [-c|--config <path>]"
    )]
    BadArgument {
        /// The offending argument.
        arg: String,
    },
    /// `--config` was passed with nothing after it.
    #[error("--config requires a path")]
    MissingConfigValue,
}
