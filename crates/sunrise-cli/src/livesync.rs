//! Dev/demo live-sync wiring: environment variables into a running sync
//! session.
//!
//! Factored out of `main` for two reasons:
//!
//! 1. The env→plan assembly ([`plan_from_env`]) is a pure function, unit-tested
//!    without touching the process environment.
//! 2. The open-core-and-start-sync sequence ([`open_with_plan`]) can be driven
//!    by an integration test against a spawned relay, with no process boundary
//!    and no second device (see `tests/live_sync.rs`).
//!
//! # Pairing is not here any more
//!
//! Two vaults that share a vault root are **not** two devices on one account.
//! Since ADR-0024 each vault mints its own account identity and Stream keys are
//! random rather than derived from the root, so a device joins an account by
//! being handed the account's identity, a `DeviceCert` issued for it, and every
//! Stream key.
//!
//! This module used to shuttle all of that through two environment variables —
//! `SUNRISE_EXPORT_PAIRING_FILE` wrote one file and `SUNRISE_PAIRING_FILE` read
//! it back — and **both are gone**. They cannot survive #105: the file they
//! moved was the whole account including `ID_S_priv`, and withholding that key
//! is what stops a revoked device certifying itself back in. A pairing is three
//! messages now, the middle one carries keys the joining device mints, and no
//! single file written at startup can stand in for a round trip.
//!
//! [`crate::pair`] is the replacement, and it is a real command rather than a
//! dev affordance: `sunrise pair offer`, `request`, `issue`, `accept`.

use std::path::{Path, PathBuf};

use std::sync::Arc;
use sunrise_auth::CredentialStore;

use sunrise_core::{
    Core, CoreConfig, CoreError, SyncConfig, TokenSource, TransportFactory, Unlock,
};
use sunrise_crypto::keys::VaultRootKey;
use sunrise_sync::DeviceSigner;

use crate::i18n::strings;

/// Env var: relay **origin** for the `/api/v1/sync` surface. Unset ⇒ sync
/// stays off.
///
/// `SseTransport` appends the routes itself, so this is an origin rather than
/// a URL to any one of them. Example for the bundled self-host server:
/// `http://127.0.0.1:8443`.
pub const ENV_SYNC_URL: &str = "SUNRISE_SYNC_URL";
/// Env var: bearer token presented as `Authorization: Bearer` on every
/// `/api/v1/sync` request.
///
/// ADR-0023 replaced the WebSocket upgrade with an SSE stream downstream and
/// typed `POST`s upstream, so there is no single upgrade at which the
/// credential is checked — each request carries the header. Unset is only
/// viable against a self-host relay running `NullVerifier`; every other
/// deployment answers an unauthenticated request with `401`.
pub const ENV_SYNC_TOKEN: &str = "SUNRISE_SYNC_TOKEN";
/// Env var: the id the relay minted for this device, presented as
/// `X-Sunrise-Device` and signed for on every request.
///
/// Normally unset — `sunrise bootstrap` records the id it was given in the
/// vault directory and this reads it from there. The override exists for the
/// same reason [`ENV_SYNC_TOKEN`] does: a relay whose registration happened
/// somewhere else.
pub const ENV_SYNC_DEVICE_ID: &str = "SUNRISE_SYNC_DEVICE_ID";

/// `raw` as the relay origin every command dials, or why it is not one.
///
/// The rule is the client layer's
/// ([`sunrise_client_core::relay_url::parse_relay_url`]): `https://`, or
/// `http://` to this machine, with no path; the words are this CLI's.
///
/// # Errors
/// The catalog sentence for the issue, naming the variable it came from.
pub fn relay_origin(raw: &str) -> Result<String, String> {
    use sunrise_client_core::relay_url::{parse_relay_url, RelayUrlIssue as I};
    parse_relay_url(raw)
        .map(sunrise_client_core::relay_url::RelayOrigin::into_string)
        .map_err(|issue| {
            let why = match issue {
                I::Empty => strings::relay_url::empty(),
                I::TooLong => strings::relay_url::too_long(),
                I::NotAUrl => strings::relay_url::not_a_url(),
                I::WebSocket => strings::relay_url::web_socket(),
                I::UnsupportedScheme => strings::relay_url::unsupported_scheme(),
                I::InsecureRemote => strings::relay_url::insecure_remote(),
                I::NotAnOrigin => strings::relay_url::not_an_origin(),
            };
            strings::relay_url::bad(ENV_SYNC_URL, &why)
        })
}

/// Filename, inside the vault directory, of the relay's id for this device.
///
/// A plain file rather than a mode-0600 one: the relay minted this id, sends
/// it in the clear on every request that uses it, and it unlocks nothing on its
/// own. What it names is the row a signature is checked against, and the
/// signature is what the secrecy rests on.
const RELAY_DEVICE_FILE: &str = "relay-device";

/// The path `sunrise bootstrap` records the relay's device id at.
#[must_use]
pub fn relay_device_path(vault_dir: &Path) -> PathBuf {
    vault_dir.join(RELAY_DEVICE_FILE)
}

/// Record the id the relay minted for this device, so later runs can sign.
///
/// Without this the CLI has a signing key and no way to say *whose* it is:
/// `X-Sunrise-Device` names a row the relay assigned at registration and never
/// mentions again, so a client that does not keep it cannot produce a binding
/// however good its key is.
///
/// # Errors
/// Any I/O failure creating the vault directory or writing the file.
pub fn save_relay_device_id(vault_dir: &Path, device_id: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(vault_dir)?;
    std::fs::write(relay_device_path(vault_dir), device_id.trim())
}

/// The recorded relay device id, if `sunrise bootstrap` has run here.
///
/// A missing or unreadable file is `None` rather than an error: an unregistered
/// device is a normal state — it is what every self-host walkthrough is — and
/// the relay refuses an unbound request only where it is configured to.
#[must_use]
pub fn load_relay_device_id(vault_dir: &Path) -> Option<String> {
    std::fs::read_to_string(relay_device_path(vault_dir))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Raw environment inputs. Kept separate from parsing so [`plan_from_env`]
/// stays a pure function over explicit values.
#[derive(Debug, Default, Clone)]
pub struct SyncEnv {
    /// Raw `SUNRISE_SYNC_URL`.
    pub url: Option<String>,
    /// Raw `SUNRISE_SYNC_TOKEN`.
    pub token: Option<String>,
    /// Access token from a previous `sunrise login`, if any. Lower precedence
    /// than [`SyncEnv::token`].
    pub stored_token: Option<String>,
    /// Raw `SUNRISE_SYNC_DEVICE_ID`.
    pub device_id: Option<String>,
    /// The relay device id `sunrise bootstrap` recorded, if any. Lower
    /// precedence than [`SyncEnv::device_id`].
    pub stored_device_id: Option<String>,
}

impl SyncEnv {
    /// Read the three live-sync env vars from the process environment.
    #[must_use]
    pub fn from_process_env() -> Self {
        Self {
            url: std::env::var(ENV_SYNC_URL).ok(),
            token: std::env::var(ENV_SYNC_TOKEN).ok(),
            stored_token: None,
            device_id: std::env::var(ENV_SYNC_DEVICE_ID).ok(),
            stored_device_id: None,
        }
    }

    /// Attach the access token from a stored login, if one is present and not
    /// already expired. An expired one is deliberately not offered: presenting
    /// it would earn a `401` and a reconnect loop, where offering nothing at
    /// least reaches a self-host relay.
    #[must_use]
    pub fn with_stored(mut self, store: &dyn CredentialStore, now_ms: u64) -> Self {
        self.stored_token = store
            .load()
            .ok()
            .flatten()
            .filter(|c| !c.is_expired_at(now_ms))
            .map(|c| c.access_token);
        self
    }

    /// Attach the relay device id `sunrise bootstrap` recorded in `vault_dir`.
    #[must_use]
    pub fn with_relay_device(mut self, vault_dir: &Path) -> Self {
        self.stored_device_id = load_relay_device_id(vault_dir);
        self
    }

    /// The bearer these inputs choose: the env token trimmed, if it is not
    /// blank, else the stored token as stored.
    ///
    /// The env var beats a stored login: `SUNRISE_SYNC_TOKEN` stays as the
    /// override for CI and for a relay whose token comes from somewhere else,
    /// but a user who ran `sunrise login` should not have to also export it.
    ///
    /// A stored token is deliberately not cleaned here: [`plan_from_env`]
    /// cleans the choice, so it never presents a blank one, and pairing over
    /// the relay takes it as it is.
    #[must_use]
    pub fn bearer(&self) -> Option<String> {
        clean(self.token.as_deref()).or_else(|| self.stored_token.clone())
    }
}

/// `s` trimmed, a blank or whitespace-only value collapsing to `None`.
fn clean(s: Option<&str>) -> Option<String> {
    s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// Parsed, validated live-sync plan the runtime executes on startup.
///
/// Not `PartialEq`: [`SyncConfig`] carries a bearer handle and has no
/// meaningful equality (see its docs).
#[derive(Debug, Default, Clone)]
pub struct SyncPlan {
    /// `Some` ⇒ start the driver against this relay; `None` ⇒ offline.
    pub sync: Option<SyncConfig>,
    /// `Some` ⇒ bind every relay request to this device row.
    ///
    /// `None` leaves the transport unsigned, which reaches a self-host relay
    /// running `NullVerifier` and is refused by anything with
    /// `require_device_sig` set.
    pub device_id: Option<String>,
}

impl SyncPlan {
    /// Whether sync is off (no relay URL was configured).
    #[must_use]
    pub const fn is_off(&self) -> bool {
        self.sync.is_none()
    }
}

/// Pure env→plan assembly (no I/O). Blank / whitespace-only values collapse to
/// `None`, so an exported-but-empty env var behaves as unset.
#[must_use]
pub fn plan_from_env(env: &SyncEnv) -> SyncPlan {
    let credential = TokenSource::new(clean(env.bearer().as_deref()));
    SyncPlan {
        sync: clean(env.url.as_deref()).map(|url| SyncConfig::new(url).with_credential(credential)),
        // Same precedence as the bearer, for the same reason: the override is
        // for a registration that happened somewhere else, and a user who ran
        // `sunrise bootstrap` should not also have to export a variable.
        device_id: clean(env.device_id.as_deref())
            .or_else(|| clean(env.stored_device_id.as_deref())),
    }
}

/// Build a [`TransportFactory`] that reaches `url` with the real [`sunrise_sync::SseTransport`]
/// on every connect attempt (initial connect + every reconnect), presenting
/// the bearer the driver read for **that attempt**.
///
/// The factory holds no bearer: the driver reads the core's
/// [`Core::sync_credential`] per attempt and hands the read over, so a
/// reconnect after a renewal presents the new token, and the driver knows
/// which version each attempt carried.
///
/// The factory itself is [`sunrise_client_core::sync::sse_factory`], the one
/// the Apple clients dial with too; the driver is transport-agnostic and calls
/// it once per connection attempt.
///
/// `signer` is the ADR-0022 device binding. It is cloned per attempt rather
/// than captured into one transport for the same reason the bearer is read per
/// attempt: a reconnect is a new transport and has to carry the binding too,
/// and the one route where that matters most is the revocation `DELETE`, which
/// runs on whatever connection the driver has at the time.
#[must_use]
pub fn sse_factory(url: &str, signer: Option<Arc<dyn DeviceSigner>>) -> TransportFactory {
    sunrise_client_core::sync::sse_factory(url, signer, None)
}

/// Execute `plan` against an already-opened `core`: start the sync driver.
/// Returns human-readable log lines for the startup banner.
///
/// It used to also write this device's pairing payload to a file. That file was
/// the whole account in the clear, `ID_S_priv` included, and withholding that
/// key is what stops a revoked device certifying itself back in (#105). There
/// is no longer any single blob a device can emit unprompted that admits
/// another one — [`crate::pair`] is a four-command exchange instead.
///
/// Not `async`, but must still be called from within a tokio runtime:
/// [`Core::start_sync`] spawns the driver task.
///
/// # Two outputs, on purpose
///
/// The returned `Vec<String>` is for the operator: it names what it touched,
/// which is what a human running the two-terminal walkthrough needs to see.
/// Those strings are not log records and must not become them — a filesystem
/// path carries the operator's home directory, and
/// `docs/10-cross-cutting/logging.md` §6 does not put that on the allowlist.
///
/// The `tracing` events emitted alongside carry the *structure* — did it work,
/// which relay host, what failed — with no paths in them. Integration tests
/// read the strings; the log reads the events.
pub fn apply_plan(core: &Arc<Core>, plan: &SyncPlan) -> Vec<String> {
    let mut log = Vec::new();

    // The relay's id for this device plus the core's signing key is the whole
    // binding; either half missing means an unsigned transport, which a
    // `require_device_sig` relay refuses and a self-host one accepts.
    let signer = plan.device_id.as_ref().map(|id| core.device_signer(id));
    match &plan.sync {
        Some(sc) => {
            // The driver presents the core's own credential cell, and `core`
            // may have been opened before this plan existed — `main` opens
            // with an empty plan first, and `recover` builds its plan after
            // registering — so the plan's bearer is handed to that cell here,
            // the way the FFI seam's `start_sync` does.
            core.sync_credential().set(sc.credential.get());
            match core.start_sync(sse_factory(&sc.url, signer.clone())) {
                Ok(()) => {
                    // The relay *host* is the sanctioned connection-diagnostic
                    // identifier (logging.md §6.2); the full URL could carry a
                    // query string, so only the host goes in.
                    tracing::info!(
                        ev = "sync.session.opening",
                        relay = %relay_host(&sc.url),
                        result = "ok",
                        "sync driver started"
                    );
                    log.push(strings::sync::driver_started(&sc.url));
                    if signer.is_none() {
                        log.push(strings::sync::not_device_bound(ENV_SYNC_DEVICE_ID));
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        ev = "sync.session.error",
                        relay = %relay_host(&sc.url),
                        result = "failed",
                        err_code = "SYNC_START_FAILED",
                        err_kind = "transient",
                        retryable = true,
                        cause = %e,
                        "sync driver did not start"
                    );
                    log.push(strings::sync::start_failed(&e.to_string()));
                }
            }
        }
        None => {
            tracing::info!(ev = "sync.session.off", result = "skipped", "sync disabled");
            log.push(strings::sync::off(ENV_SYNC_URL));
        }
    }

    log
}

/// The `host[:port]` of a relay URL, for the `relay` log field.
///
/// Everything after the authority is dropped: a `http://…?access_token=…`
/// must never reach a log, and the host is all a connection diagnostic needs.
/// Falls back to `"unknown"` rather than echoing an unparsable string back.
#[must_use]
pub fn relay_host(url: &str) -> String {
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    // Strip any `user:pass@` credential prefix.
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if host.is_empty() {
        "unknown".to_string()
    } else {
        host.to_string()
    }
}

/// Open a core at `vault_dir` keyed by `root`, then execute `plan` (start
/// sync). Returns the `Arc<Core>` plus the startup log.
///
/// This is exactly the sequence the binary runs at startup, factored out so the
/// integration test can drive it against a spawned relay without a TTY.
///
/// `root` stays an explicit argument rather than being resolved in here: where
/// a root comes from is [`crate::vault`]'s question, and a two-replica test has
/// to be able to say so. A shared root is not *sufficient* to make two vaults
/// one account; `paired` is what does that.
///
/// `paired` is `Some` exactly once per device, on the open that
/// `sunrise pair accept` performs — see [`crate::pair`]. It used to be read
/// from a file named by an environment variable on every open, which cannot
/// work now: the material a device joins with includes a `DeviceCert` issued
/// for keys that device minted during the pairing, so there is nothing to read
/// until a pairing has actually happened.
///
/// # Errors
/// Whatever `Core::open` refuses, including a pairing payload whose cert does
/// not name this device's keys.
pub async fn open_with_plan(
    vault_dir: PathBuf,
    app: &str,
    root: [u8; 32],
    plan: &SyncPlan,
    paired: Option<Box<sunrise_pairing::PairingPayload>>,
) -> Result<(Arc<Core>, Vec<String>), CoreError> {
    let mut cfg = CoreConfig::production(vault_dir, app.to_string())
        .with_build_commit(crate::stamp::DESCRIBE);
    // Seed the config's sync URL for parity with the driver's dialing target;
    // the driver itself takes the already-built factory from `apply_plan`.
    cfg.sync.clone_from(&plan.sync);
    let preamble = Vec::new();
    let core = Arc::new(
        Core::open(
            cfg,
            Unlock::DevicePaired {
                root: VaultRootKey::from_bytes(root),
                paired,
            },
        )
        .await?,
    );
    let mut log = preamble;
    log.extend(apply_plan(&core, plan));
    Ok((core, log))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The id the relay minted has to survive the process that received it:
    /// `X-Sunrise-Device` names that row on every later request and the relay
    /// never repeats the id, so a client that only printed it would hold a
    /// signing key with nothing to attach it to.
    #[test]
    fn a_recorded_relay_device_id_comes_back_and_reaches_the_plan() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_relay_device_id(dir.path()).is_none());

        save_relay_device_id(dir.path(), "dev_01J8ZQ7X9K3M5N7P9R1T3V5W7Y").unwrap();
        assert_eq!(
            load_relay_device_id(dir.path()).as_deref(),
            Some("dev_01J8ZQ7X9K3M5N7P9R1T3V5W7Y")
        );

        let plan = plan_from_env(
            &SyncEnv {
                url: Some("http://127.0.0.1:8443".into()),
                ..SyncEnv::default()
            }
            .with_relay_device(dir.path()),
        );
        assert_eq!(
            plan.device_id.as_deref(),
            Some("dev_01J8ZQ7X9K3M5N7P9R1T3V5W7Y"),
            "a bootstrapped vault signs without anyone exporting a variable"
        );
    }

    /// An unregistered vault is a valid plan — it is what every self-host
    /// walkthrough is — so a missing file leaves the transport unbound rather
    /// than failing the startup.
    #[test]
    fn an_unregistered_vault_plans_an_unbound_transport() {
        let dir = tempfile::tempdir().unwrap();
        let plan = plan_from_env(
            &SyncEnv {
                url: Some("http://127.0.0.1:8443".into()),
                ..SyncEnv::default()
            }
            .with_relay_device(dir.path()),
        );
        assert!(plan.device_id.is_none());
        assert!(!plan.is_off());
    }

    /// The override beats the recorded id, matching the bearer's precedence:
    /// both exist for a registration that happened somewhere else.
    #[test]
    fn the_env_override_beats_the_recorded_device_id() {
        let dir = tempfile::tempdir().unwrap();
        save_relay_device_id(dir.path(), "dev_recorded").unwrap();
        let plan = plan_from_env(
            &SyncEnv {
                url: Some("http://127.0.0.1:8443".into()),
                device_id: Some("  dev_from_env  ".into()),
                ..SyncEnv::default()
            }
            .with_relay_device(dir.path()),
        );
        assert_eq!(plan.device_id.as_deref(), Some("dev_from_env"));
    }

    /// A blank recorded id is unset, not a device named "": an empty
    /// `X-Sunrise-Device` is refused where an absent one is at least the
    /// self-host case.
    #[test]
    fn a_blank_recorded_device_id_is_treated_as_unset() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(relay_device_path(dir.path()), "   \n").unwrap();
        assert!(load_relay_device_id(dir.path()).is_none());
    }

    #[test]
    fn plan_is_off_with_no_env() {
        let plan = plan_from_env(&SyncEnv::default());
        assert!(plan.is_off());
        assert!(plan.device_id.is_none());
    }

    #[test]
    fn a_token_reaches_the_sync_config() {
        let plan = plan_from_env(&SyncEnv {
            url: Some("http://127.0.0.1:8443".into()),
            token: Some("  eyJhbGciOiJSUzI1NiJ9  ".into()),
            stored_token: None,
            ..SyncEnv::default()
        });
        assert_eq!(
            plan.sync.as_ref().unwrap().credential.get().as_deref(),
            Some("eyJhbGciOiJSUzI1NiJ9"),
            "the bearer is trimmed and carried, so the upgrade can present it"
        );
    }

    /// Sync against a self-host relay is still configurable with no token at
    /// all — `NullVerifier` accepts an absent bearer, and requiring one here
    /// would make the single-binary walkthrough impossible.
    #[test]
    fn no_token_is_a_valid_plan() {
        let plan = plan_from_env(&SyncEnv {
            url: Some("http://127.0.0.1:8443".into()),
            ..SyncEnv::default()
        });
        assert!(!plan.sync.as_ref().unwrap().credential.is_set());
        assert!(!plan.is_off());
    }

    /// A blank export must not become a `Some("")` bearer: an empty
    /// `Authorization: Bearer ` header is worse than none, since it reaches the
    /// verifier as a token to reject rather than as an absent one.
    #[test]
    fn a_blank_token_is_treated_as_unset() {
        let plan = plan_from_env(&SyncEnv {
            url: Some("http://127.0.0.1:8443".into()),
            token: Some("   ".into()),
            stored_token: None,
            ..SyncEnv::default()
        });
        assert!(!plan.sync.as_ref().unwrap().credential.is_set());
    }

    /// Whitespace-only exports collapse to `None`, so an exported-but-empty
    /// variable behaves as unset rather than as a relay at "".
    #[test]
    fn plan_reads_the_url_and_the_device_id_and_trims_both() {
        let env = SyncEnv {
            url: Some("  http://127.0.0.1:8443 ".into()),
            token: None,
            stored_token: None,
            device_id: Some("  dev_01J  ".into()),
            stored_device_id: Some("   ".into()),
        };
        let plan = plan_from_env(&env);
        assert_eq!(
            plan.sync.as_ref().map(|s| s.url.as_str()),
            Some("http://127.0.0.1:8443")
        );
        assert_eq!(plan.device_id.as_deref(), Some("dev_01J"));
        assert!(!plan.is_off());

        let blank = plan_from_env(&SyncEnv {
            device_id: Some("   ".into()),
            ..SyncEnv::default()
        });
        assert_eq!(blank.device_id, None);
    }

    #[test]
    fn relay_host_keeps_only_the_authority() {
        assert_eq!(relay_host("http://127.0.0.1:8443"), "127.0.0.1:8443");
        assert_eq!(
            relay_host("wss://relay.example.com/sync"),
            "relay.example.com"
        );
        assert_eq!(
            relay_host("relay.example.com:9000"),
            "relay.example.com:9000"
        );
    }

    #[test]
    fn relay_host_drops_credentials_and_query() {
        assert_eq!(
            relay_host("wss://user:hunter2@relay.example/sync?access_token=SECRET"),
            "relay.example"
        );
        assert_eq!(relay_host("http://h#frag"), "h");
    }

    #[test]
    fn relay_host_falls_back_rather_than_echoing_garbage() {
        assert_eq!(relay_host(""), "unknown");
        assert_eq!(relay_host("http:///"), "unknown");
    }

    #[test]
    fn blank_url_stays_off() {
        let env = SyncEnv {
            url: Some(String::new()),
            ..SyncEnv::default()
        };
        assert!(plan_from_env(&env).is_off());
    }

    /// A stored login is enough to sync — the whole point of `sunrise login`.
    #[test]
    fn a_stored_login_supplies_the_bearer() {
        let dir = tempfile::tempdir().unwrap();
        let store = sunrise_auth::FileStore::in_dir(dir.path());
        store
            .save(&sunrise_auth::Credentials::new(
                "stored-access".into(),
                None,
                Some(3600),
                0,
            ))
            .unwrap();
        let env = SyncEnv {
            url: Some("wss://relay.example/sync".into()),
            token: None,
            stored_token: None,
            device_id: None,
            stored_device_id: None,
        }
        .with_stored(&store, 0);
        let plan = plan_from_env(&env);
        assert_eq!(
            plan.sync.unwrap().credential.get().as_deref(),
            Some("stored-access")
        );
    }

    /// The env var still wins, for CI and for a token minted elsewhere.
    #[test]
    fn the_env_token_overrides_a_stored_login() {
        let dir = tempfile::tempdir().unwrap();
        let store = sunrise_auth::FileStore::in_dir(dir.path());
        store
            .save(&sunrise_auth::Credentials::new(
                "stored-access".into(),
                None,
                Some(3600),
                0,
            ))
            .unwrap();
        let env = SyncEnv {
            url: Some("wss://relay.example/sync".into()),
            token: Some("from-env".into()),
            stored_token: None,
            device_id: None,
            stored_device_id: None,
        }
        .with_stored(&store, 0);
        assert_eq!(
            plan_from_env(&env)
                .sync
                .unwrap()
                .credential
                .get()
                .as_deref(),
            Some("from-env")
        );
    }

    /// A blank `SUNRISE_SYNC_TOKEN` is unset, so a stored login behind it
    /// still supplies the bearer rather than the blank export hiding it.
    #[test]
    fn a_blank_env_token_falls_back_to_a_stored_login() {
        let dir = tempfile::tempdir().unwrap();
        let store = sunrise_auth::FileStore::in_dir(dir.path());
        store
            .save(&sunrise_auth::Credentials::new(
                "stored-access".into(),
                None,
                Some(3600),
                0,
            ))
            .unwrap();
        let env = SyncEnv {
            url: Some("wss://relay.example/sync".into()),
            token: Some("   ".into()),
            ..SyncEnv::default()
        }
        .with_stored(&store, 0);
        assert_eq!(
            plan_from_env(&env)
                .sync
                .unwrap()
                .credential
                .get()
                .as_deref(),
            Some("stored-access")
        );
    }

    /// A stored login whose token is blank is not offered, empty or
    /// whitespace: it collapses to no bearer exactly as a blank export does.
    #[test]
    fn a_blank_stored_token_is_not_offered() {
        for blank in ["", "   "] {
            let dir = tempfile::tempdir().unwrap();
            let store = sunrise_auth::FileStore::in_dir(dir.path());
            store
                .save(&sunrise_auth::Credentials::new(
                    blank.into(),
                    None,
                    Some(3600),
                    0,
                ))
                .unwrap();
            let env = SyncEnv {
                url: Some("wss://relay.example/sync".into()),
                ..SyncEnv::default()
            }
            .with_stored(&store, 0);
            assert_eq!(
                env.stored_token.as_deref(),
                Some(blank),
                "the store hands the blank token back as it was saved"
            );
            assert_eq!(
                plan_from_env(&env).sync.unwrap().credential.get(),
                None,
                "a blank stored token {blank:?} must not be presented"
            );
        }
    }

    /// The plan cleans what [`SyncEnv::bearer`] chose, so a stored token that
    /// the bearer hands over as stored reaches the relay trimmed.
    #[test]
    fn the_plan_trims_the_stored_token_the_bearer_chose() {
        let env = SyncEnv {
            url: Some("wss://relay.example/sync".into()),
            stored_token: Some("  stored-access  ".into()),
            ..SyncEnv::default()
        };
        assert_eq!(env.bearer().as_deref(), Some("  stored-access  "));
        assert_eq!(
            plan_from_env(&env)
                .sync
                .unwrap()
                .credential
                .get()
                .as_deref(),
            Some("stored-access")
        );
    }

    /// An expired stored token is not offered. Presenting it earns a `401` and
    /// a reconnect loop; offering nothing at least reaches a self-host relay.
    #[test]
    fn an_expired_stored_login_is_not_offered() {
        let dir = tempfile::tempdir().unwrap();
        let store = sunrise_auth::FileStore::in_dir(dir.path());
        store
            .save(&sunrise_auth::Credentials::new(
                "stale".into(),
                None,
                Some(1),
                0,
            ))
            .unwrap();
        let env = SyncEnv {
            url: Some("wss://relay.example/sync".into()),
            token: None,
            stored_token: None,
            device_id: None,
            stored_device_id: None,
        }
        .with_stored(&store, 10_000);
        assert_eq!(
            plan_from_env(&env).sync.unwrap().credential.get(),
            None,
            "an expired token must not be presented"
        );
    }

    /// The plan's bearer reaches the cell the driver reads, even when the core
    /// was opened before the plan existed.
    ///
    /// `main` opens the vault with an empty plan and `recover` builds its plan
    /// only after registering, so in both the core's credential cell is not the
    /// plan's. The driver reads the core's cell per attempt and hands that read
    /// to the factory; without the hand-over in `apply_plan` every connect
    /// would present no bearer at all.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_plan_bearer_reaches_a_core_opened_without_it() {
        let dir = tempfile::tempdir().unwrap();
        let (core, _) = open_with_plan(
            dir.path().to_path_buf(),
            "0.1.0+test",
            [7u8; 32],
            &SyncPlan::default(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(core.sync_credential().get(), None, "opened with no plan");

        let plan = SyncPlan {
            // Nothing listens on port 9; the driver retries in the background
            // and the assertion does not wait on it.
            sync: Some(
                SyncConfig::new("http://127.0.0.1:9")
                    .with_credential(TokenSource::new(Some("planned-bearer".into()))),
            ),
            device_id: None,
        };
        let _ = apply_plan(&core, &plan);
        assert_eq!(
            core.sync_credential().get().as_deref(),
            Some("planned-bearer"),
            "the driver's cell must hold the bearer the plan carries"
        );
        core.shutdown().await;
    }
}
