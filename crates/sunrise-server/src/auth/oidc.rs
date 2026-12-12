//! JWKS-backed OIDC access-token verifier.
//!
//! Implements step 1–3 of `docs/06-server/auth.md` §per-request auth:
//!
//! 1. Fetch the issuer's discovery document, then its JWKS, caching both for
//!    the lifetime the discovery document's `Cache-Control` allows.
//! 2. Verify the signature against the JWK named by the token's `kid`, then
//!    `iss`, `aud`, `exp` and `nbf`.
//! 3. Hand back a [`Subject`] keyed on `(iss, sub)` for the account lookup.
//!
//! # Why the claim checks are ours and not the library's
//!
//! `jsonwebtoken` can validate `exp`/`nbf` itself, but it reads the wall clock
//! through `SystemTime::now`. This workspace takes time from an injected
//! [`Clock`] so that expiry is a property a test can *state* rather than
//! wait for. So the library does what only it can do — the signature — and the
//! temporal and identity claims are checked here against `Clock`.
//!
//! # Algorithm confusion
//!
//! The verifying algorithm is pinned to the JWK's own `alg` when the issuer
//! publishes one, and otherwise to the token header's `alg` filtered through
//! [`is_supported_alg`], which admits asymmetric algorithms only. A JWKS
//! containing a symmetric (`oct`) key is refused outright. Without both guards
//! an attacker who can read the JWKS — it is public by construction — could
//! sign an `HS256` token using the RSA public key as the HMAC secret.

use std::sync::Arc;

use async_trait::async_trait;
use jsonwebtoken::jwk::{AlgorithmParameters, Jwk, JwkSet};
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use parking_lot::Mutex;
use serde::Deserialize;

use super::http::{CachePolicy, HttpFetch, HttpResponse};
use super::{AuthError, StepUp, Subject, TokenVerifier, Verified};
use crate::state::Clock;

/// The URI-namespaced device-id claim from `docs/06-server/auth.md`
/// §device-binding (RFC 7519 §4.2).
pub const DEVICE_ID_CLAIM: &str = "https://sunrise.app/device_id";

/// Fallback JWKS lifetime when the issuer publishes no `Cache-Control`.
const DEFAULT_JWKS_TTL_SECS: u64 = 300;

/// Floor on how often an unknown `kid` may trigger a JWKS refetch.
///
/// Key rotation is real: an issuer can start signing with a `kid` we have never
/// seen, and refusing until the TTL lapses would lock every user out for
/// minutes. But refetching on *every* unknown `kid` hands an unauthenticated
/// caller a way to drive one outbound request per forged token, so the refetch
/// is rate-limited rather than unconditional.
const MIN_REFETCH_INTERVAL_SECS: u64 = 60;

/// Deadline on one whole key-set refresh — the discovery document and the
/// JWKS together — in seconds.
///
/// Without one, an issuer that accepts the connection and never answers holds
/// every request waiting on the refresh for as long as the socket stays open.
pub const DEFAULT_FETCH_TIMEOUT_SECS: u64 = 10;

/// How long past its cache lifetime the last good key set keeps verifying
/// tokens while refreshes fail, in seconds.
///
/// An issuer outage otherwise rejects every token the moment the cache lapses,
/// although the keys that signed those tokens were good a minute ago. The
/// bound is what keeps a key the issuer has since withdrawn from verifying
/// forever behind an outage: an hour covers the one-hour access-token lifetime
/// `docs/06-server/auth.md` assumes, so a token minted just before the issuer
/// went down verifies until it expires.
pub const DEFAULT_MAX_STALE_SECS: u64 = 3600;

/// How long after a failed refresh the next one may start, in seconds.
///
/// While it runs, a request is answered from the stale key set where one
/// covers it and refused as unavailable where none does, rather than each
/// request starting a fetch of its own against an issuer that just failed.
const FAILED_REFRESH_BACKOFF_SECS: u64 = 10;

/// Configuration for [`OidcVerifier`].
#[derive(Debug, Clone)]
pub struct OidcConfig {
    /// Expected `iss`, and the base the discovery document is fetched from.
    pub issuer: String,
    /// Expected `aud` — the server's configured OIDC client id.
    pub audience: String,
    /// Clock skew tolerated on `exp` and `nbf`, in seconds.
    pub leeway_secs: u64,
    /// JWKS cache lifetime used when the issuer sends no `Cache-Control`.
    pub default_ttl_secs: u64,
    /// Deadline on one refresh, discovery and JWKS together.
    pub fetch_timeout: std::time::Duration,
    /// How long past its lifetime the last good key set is served while
    /// refreshes fail, in seconds. See [`DEFAULT_MAX_STALE_SECS`].
    pub max_stale_secs: u64,
}

impl OidcConfig {
    /// Construct with the documented defaults.
    #[must_use]
    pub fn new(issuer: impl Into<String>, audience: impl Into<String>) -> Self {
        Self {
            issuer: issuer.into(),
            audience: audience.into(),
            leeway_secs: 60,
            default_ttl_secs: DEFAULT_JWKS_TTL_SECS,
            fetch_timeout: std::time::Duration::from_secs(DEFAULT_FETCH_TIMEOUT_SECS),
            max_stale_secs: DEFAULT_MAX_STALE_SECS,
        }
    }
}

/// The OIDC discovery document, reduced to the two fields we use.
#[derive(Debug, Deserialize)]
struct Discovery {
    issuer: String,
    jwks_uri: String,
}

/// A JWKS held in memory with the instant it stops being trusted.
#[derive(Debug)]
struct CachedJwks {
    keys: JwkSet,
    expires_at_ms: u64,
    /// Last time a refresh started, for rate limiting the refetch an unknown
    /// `kid` forces.
    last_forced_refetch_ms: u64,
}

/// What the verifier knows about the issuer's key set.
#[derive(Debug, Default)]
struct KeyCache {
    /// The last key set a refresh fetched, kept after it lapses so a failed
    /// refresh can fall back on it.
    jwks: Option<CachedJwks>,
    /// When the last refresh failed, cleared by the next one that succeeds.
    failed_at_ms: Option<u64>,
    /// Bumped by every refresh that ends, so a request that queued behind one
    /// can tell that it finished and read its outcome instead of fetching
    /// again.
    generation: u64,
}

/// What the cache says about one `kid`, before any fetch.
enum Lookup {
    /// A key answers for it.
    Found(Jwk),
    /// The answer is a refusal, and fetching would not change it.
    Refused(AuthError),
    /// A refresh is needed. `generation` is the cache's at the time, so a
    /// request that waited on someone else's refresh can see it end.
    Fetch { generation: u64 },
}

/// Verifier that validates OIDC access tokens against the issuer's JWKS.
#[derive(Debug)]
pub struct OidcVerifier {
    config: OidcConfig,
    http: Arc<dyn HttpFetch>,
    clock: Arc<dyn Clock>,
    cache: Mutex<KeyCache>,
    /// Held for the length of one refresh, so concurrent requests that find
    /// the cache cold, lapsed, or missing a `kid` coalesce onto one fetch
    /// rather than each starting their own against the issuer.
    refresh: tokio::sync::Mutex<()>,
    /// Where `sunrise_oidc_jwks_fetch_total` is counted. A registry of its
    /// own until [`with_metrics`](Self::with_metrics) hands it the server's.
    metrics: crate::Metrics,
}

impl OidcVerifier {
    /// Build a verifier over an injected HTTP surface and clock.
    #[must_use]
    pub fn new(config: OidcConfig, http: Arc<dyn HttpFetch>, clock: Arc<dyn Clock>) -> Self {
        Self {
            config,
            http,
            clock,
            cache: Mutex::new(KeyCache::default()),
            refresh: tokio::sync::Mutex::new(()),
            metrics: crate::Metrics::new(),
        }
    }

    /// Count key-set fetches into `metrics`, the server's registry.
    #[must_use]
    pub fn with_metrics(mut self, metrics: crate::Metrics) -> Self {
        self.metrics = metrics;
        self
    }

    /// Build the verifier a server's [`crate::ServerConfig`] describes, over
    /// the production HTTPS fetcher, on the server's clock and counting its
    /// key-set fetches in the server's registry.
    ///
    /// `None` when no issuer is configured, which is the self-host case: the
    /// caller then leaves [`crate::NullVerifier`] in place and
    /// `ServerConfig::validate` holds it to loopback.
    #[must_use]
    pub fn from_server_state(state: &crate::ServerState) -> Option<Self> {
        let cfg = &state.config;
        let issuer = cfg.oidc_issuer.clone()?;
        let audience = cfg.oidc_client_id.clone()?;
        Some(
            Self::new(
                OidcConfig {
                    leeway_secs: cfg.token_leeway_secs,
                    default_ttl_secs: cfg.jwks_default_ttl_secs,
                    ..OidcConfig::new(issuer, audience)
                },
                Arc::new(super::http::HttpsFetch::new()),
                Arc::clone(&state.clock),
            )
            .with_metrics(state.metrics.clone()),
        )
    }

    /// The discovery URL for the configured issuer.
    #[must_use]
    pub fn discovery_url(&self) -> String {
        format!(
            "{}/.well-known/openid-configuration",
            self.config.issuer.trim_end_matches('/')
        )
    }

    /// Return a JWK for `kid`, fetching the JWKS if the cache is cold, lapsed,
    /// or does not know the key.
    ///
    /// One refresh runs at a time. A request that needs one while another is
    /// running either answers from the lapsed key set, where that still covers
    /// its `kid`, or waits for the running refresh and reads its outcome; it
    /// never starts a second fetch. A refresh that fails leaves the last good
    /// key set in place, which keeps verifying for
    /// [`OidcConfig::max_stale_secs`] past its lifetime.
    async fn key_for(&self, kid: Option<&str>) -> Result<Jwk, AuthError> {
        let generation = match self.lookup(kid, self.clock.now_ms()) {
            Lookup::Found(jwk) => return Ok(jwk),
            Lookup::Refused(e) => return Err(e),
            Lookup::Fetch { generation } => generation,
        };

        let _flight = if let Ok(flight) = self.refresh.try_lock() {
            flight
        } else {
            // Somebody else's refresh is running, and may be about to run
            // into its deadline. A lapsed key set that covers this `kid`
            // answers now rather than after it.
            if let Some(jwk) = self.cached_key(kid, self.clock.now_ms()) {
                return Ok(jwk);
            }
            self.refresh.lock().await
        };
        if self.cache.lock().generation != generation {
            // The refresh this request queued behind has ended. Its outcome is
            // the answer: fetching again is the stampede the lock prevents.
            return self.after_refresh(kid, self.clock.now_ms());
        }

        let started_ms = self.clock.now_ms();
        if let Some(c) = self.cache.lock().jwks.as_mut() {
            // Counted from the start, so a refresh that fails still throttles
            // the next unknown `kid`.
            c.last_forced_refetch_ms = started_ms;
        }
        let fetched = tokio::time::timeout(self.config.fetch_timeout, self.fetch_jwks())
            .await
            .unwrap_or_else(|_| {
                Err(AuthError::Transport(format!(
                    "refreshing the key set of {} took longer than {} ms",
                    self.config.issuer,
                    self.config.fetch_timeout.as_millis()
                )))
            });
        // Every fetch is counted, the throttled `kid`-miss refetch included:
        // a rising rate of those is the forged-token traffic the throttle
        // exists for.
        self.metrics.incr_with(
            "sunrise_oidc_jwks_fetch_total",
            &[("result", if fetched.is_ok() { "ok" } else { "failed" })],
        );

        let now_ms = self.clock.now_ms();
        let mut cache = self.cache.lock();
        cache.generation = cache.generation.wrapping_add(1);
        match fetched {
            Ok((keys, ttl_secs)) => {
                let found = find_key(&keys, kid).cloned();
                cache.jwks = Some(CachedJwks {
                    keys,
                    expires_at_ms: started_ms.saturating_add(ttl_secs.saturating_mul(1000)),
                    last_forced_refetch_ms: started_ms,
                });
                cache.failed_at_ms = None;
                found.ok_or_else(|| no_key(kid))
            }
            Err(e) => {
                cache.failed_at_ms = Some(now_ms);
                let stale = cache
                    .jwks
                    .as_ref()
                    .and_then(|c| self.usable_key(c, kid, now_ms));
                if let Some(jwk) = stale {
                    tracing::warn!(
                        ev = "srv.auth.jwks_stale",
                        cause = %e,
                        "OIDC key-set refresh failed; verifying with the last good key set"
                    );
                    return Ok(jwk);
                }
                Err(e)
            }
        }
    }

    /// What the cache answers for `kid` at `now_ms`, before any fetch.
    fn lookup(&self, kid: Option<&str>, now_ms: u64) -> Lookup {
        let cache = self.cache.lock();
        if let Some(c) = cache.jwks.as_ref() {
            if now_ms < c.expires_at_ms {
                if let Some(jwk) = find_key(&c.keys, kid) {
                    return Lookup::Found(jwk.clone());
                }
                // Live cache, unknown kid: rotation, or a forged token.
                if now_ms.saturating_sub(c.last_forced_refetch_ms)
                    < MIN_REFETCH_INTERVAL_SECS * 1000
                {
                    return Lookup::Refused(no_key(kid));
                }
            }
        }
        // A refresh failed moments ago: answer from what is cached rather than
        // send every request at an issuer that is not answering.
        if cache
            .failed_at_ms
            .is_some_and(|at| now_ms.saturating_sub(at) < FAILED_REFRESH_BACKOFF_SECS * 1000)
        {
            return match cache
                .jwks
                .as_ref()
                .and_then(|c| self.usable_key(c, kid, now_ms))
            {
                Some(jwk) => Lookup::Found(jwk),
                None => Lookup::Refused(issuer_unavailable(kid)),
            };
        }
        Lookup::Fetch {
            generation: cache.generation,
        }
    }

    /// The answer a request that waited on somebody else's refresh reads off
    /// its outcome.
    fn after_refresh(&self, kid: Option<&str>, now_ms: u64) -> Result<Jwk, AuthError> {
        let cache = self.cache.lock();
        if let Some(jwk) = cache
            .jwks
            .as_ref()
            .and_then(|c| self.usable_key(c, kid, now_ms))
        {
            return Ok(jwk);
        }
        if cache.failed_at_ms.is_some() {
            return Err(issuer_unavailable(kid));
        }
        Err(no_key(kid))
    }

    /// The cached key for `kid`, live or lapsed, if it is still usable.
    fn cached_key(&self, kid: Option<&str>, now_ms: u64) -> Option<Jwk> {
        self.cache
            .lock()
            .jwks
            .as_ref()
            .and_then(|c| self.usable_key(c, kid, now_ms))
    }

    /// `kid`'s key in `cached`, while the set is inside its lifetime plus the
    /// stale window.
    fn usable_key(&self, cached: &CachedJwks, kid: Option<&str>, now_ms: u64) -> Option<Jwk> {
        let usable_until = cached
            .expires_at_ms
            .saturating_add(self.config.max_stale_secs.saturating_mul(1000));
        if now_ms >= usable_until {
            return None;
        }
        find_key(&cached.keys, kid).cloned()
    }

    /// Fetch discovery + JWKS. Returns the key set and the lifetime to cache it
    /// for, which comes from the discovery document's `Cache-Control` per
    /// `docs/06-server/auth.md`, falling back to the JWKS response's own
    /// directive and then to the configured default.
    async fn fetch_jwks(&self) -> Result<(JwkSet, u64), AuthError> {
        let disco_res = self.http.get(&self.discovery_url()).await?;
        expect_ok(&disco_res, "discovery document")?;
        let disco: Discovery = serde_json::from_slice(&disco_res.body)
            .map_err(|e| AuthError::Transport(format!("discovery document is not JSON: {e}")))?;

        // A discovery document that names a different issuer than the one we
        // are configured for is either a misconfiguration or a redirect onto a
        // hostile IdP. Either way its `jwks_uri` must not be trusted.
        if disco.issuer.trim_end_matches('/') != self.config.issuer.trim_end_matches('/') {
            return Err(AuthError::Transport(format!(
                "discovery document declares issuer {:?}, expected {:?}",
                disco.issuer, self.config.issuer
            )));
        }

        let jwks_res = self.http.get(&disco.jwks_uri).await?;
        expect_ok(&jwks_res, "JWKS")?;
        let keys: JwkSet = serde_json::from_slice(&jwks_res.body)
            .map_err(|e| AuthError::Transport(format!("JWKS is not a valid key set: {e}")))?;

        let ttl = self.cache_ttl(disco_res.cache_policy(), jwks_res.cache_policy());
        Ok((keys, ttl))
    }

    /// Reconcile the discovery document's caching instruction with the JWKS
    /// response's own. The discovery document leads, per
    /// `docs/06-server/auth.md`, but a `no-store` from either end wins: caching
    /// a key set the issuer asked us not to keep is the failure that leaves a
    /// compromised key live after the issuer pulled it.
    fn cache_ttl(&self, discovery: CachePolicy, jwks: CachePolicy) -> u64 {
        if discovery == CachePolicy::NoStore || jwks == CachePolicy::NoStore {
            return 0;
        }
        match (discovery, jwks) {
            (CachePolicy::MaxAge(secs), _)
            | (CachePolicy::Unspecified, CachePolicy::MaxAge(secs)) => secs,
            _ => self.config.default_ttl_secs,
        }
    }
}

/// The refusal for a `kid` no key in the set answers for.
fn no_key(kid: Option<&str>) -> AuthError {
    AuthError::Invalid(format!("no JWK matches kid {}", kid.unwrap_or("<none>")))
}

/// The failure for a `kid` the cache cannot answer while the issuer is not
/// answering either: the token was neither verified nor refused.
fn issuer_unavailable(kid: Option<&str>) -> AuthError {
    AuthError::Transport(format!(
        "the last key-set refresh failed and no usable cached key matches kid {}",
        kid.unwrap_or("<none>")
    ))
}

fn expect_ok(res: &HttpResponse, what: &str) -> Result<(), AuthError> {
    if res.status == 200 {
        Ok(())
    } else {
        Err(AuthError::Transport(format!(
            "{what} fetch returned HTTP {}",
            res.status
        )))
    }
}

/// Find the JWK a token's `kid` names.
///
/// A token with no `kid` is only resolvable when the issuer publishes exactly
/// one key; picking arbitrarily from a multi-key set would let an attacker
/// choose which key their token is checked against by omitting the header.
fn find_key<'a>(set: &'a JwkSet, kid: Option<&str>) -> Option<&'a Jwk> {
    match kid {
        Some(kid) => set.find(kid),
        None if set.keys.len() == 1 => set.keys.first(),
        None => None,
    }
}

/// Whether an algorithm is one we will verify a bearer token with.
///
/// Asymmetric only: `HS*` would treat the (public) JWKS material as a shared
/// secret, and `none` is not representable here at all.
#[must_use]
pub fn is_supported_alg(alg: Algorithm) -> bool {
    matches!(
        alg,
        Algorithm::RS256
            | Algorithm::RS384
            | Algorithm::RS512
            | Algorithm::PS256
            | Algorithm::PS384
            | Algorithm::PS512
            | Algorithm::ES256
            | Algorithm::ES384
            | Algorithm::EdDSA
    )
}

/// `aud` is either a string or an array of strings (RFC 7519 §4.1.3).
#[derive(Debug, Deserialize, Default)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
    #[default]
    Absent,
}

impl Audience {
    fn contains(&self, want: &str) -> bool {
        match self {
            Self::One(a) => a == want,
            Self::Many(v) => v.iter().any(|a| a == want),
            Self::Absent => false,
        }
    }
}

/// The claims we read off a verified token.
#[derive(Debug, Deserialize)]
struct Claims {
    iss: String,
    sub: String,
    #[serde(default)]
    aud: Audience,
    #[serde(default)]
    exp: Option<i64>,
    #[serde(default)]
    nbf: Option<i64>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default, rename = "https://sunrise.app/device_id")]
    device_id: Option<String>,
    /// Authentication context class reference (OIDC Core §2).
    #[serde(default)]
    acr: Option<String>,
    /// Authentication methods (RFC 8176). Either a list or, from issuers that
    /// send one method as a bare string, a single value.
    #[serde(default)]
    amr: Amr,
    /// When the end user authenticated, seconds since the epoch. Distinct from
    /// `iat`, which a refresh moves and this does not — see
    /// [`super::StepUp`].
    #[serde(default)]
    auth_time: Option<i64>,
}

/// `amr` is an array by RFC 8176, and some issuers send a bare string.
///
/// Accepted rather than refused because the shape is the issuer's choice and
/// refusing it would fail *closed on the wrong axis*: a token that really does
/// carry a strong method would be read as carrying none, and the operator
/// would conclude their `amr` policy is broken rather than that their IdP
/// spells the claim differently.
#[derive(Debug, Deserialize, Default)]
#[serde(untagged)]
enum Amr {
    One(String),
    Many(Vec<String>),
    #[default]
    Absent,
}

impl Amr {
    fn into_vec(self) -> Vec<String> {
        match self {
            Self::One(a) => vec![a],
            Self::Many(v) => v,
            Self::Absent => Vec::new(),
        }
    }
}

#[async_trait]
impl TokenVerifier for OidcVerifier {
    async fn verify(&self, bearer: &str) -> Result<Verified, AuthError> {
        if bearer.trim().is_empty() {
            return Err(AuthError::Missing);
        }
        let header =
            decode_header(bearer).map_err(|e| AuthError::Invalid(format!("header: {e}")))?;
        if !is_supported_alg(header.alg) {
            return Err(AuthError::Invalid(format!(
                "unsupported token algorithm {:?}",
                header.alg
            )));
        }

        let jwk = self.key_for(header.kid.as_deref()).await?;
        if matches!(jwk.algorithm, AlgorithmParameters::OctetKey(_)) {
            return Err(AuthError::Invalid(
                "JWKS contains a symmetric key; refusing to verify a bearer token with it".into(),
            ));
        }
        // Pin the algorithm to the key's own `alg` where the issuer declares
        // one, so the token header cannot select it.
        let alg = match jwk.common.key_algorithm.and_then(key_alg_to_alg) {
            Some(declared) => {
                if declared != header.alg {
                    return Err(AuthError::Invalid(format!(
                        "token alg {:?} does not match the JWK's declared alg {declared:?}",
                        header.alg
                    )));
                }
                declared
            }
            None => header.alg,
        };

        let key = DecodingKey::from_jwk(&jwk)
            .map_err(|e| AuthError::Invalid(format!("unusable JWK: {e}")))?;

        // The library verifies the signature; every claim below is checked here
        // against the injected clock.
        let mut validation = Validation::new(alg);
        validation.required_spec_claims.clear();
        validation.validate_exp = false;
        validation.validate_nbf = false;
        validation.validate_aud = false;
        let data = decode::<Claims>(bearer, &key, &validation)
            .map_err(|e| AuthError::Invalid(format!("signature: {e}")))?;
        let claims = data.claims;

        if claims.iss.trim_end_matches('/') != self.config.issuer.trim_end_matches('/') {
            return Err(AuthError::Invalid(format!(
                "issuer {:?} is not this server's issuer",
                claims.iss
            )));
        }
        if !claims.aud.contains(&self.config.audience) {
            return Err(AuthError::Invalid(
                "token audience does not include this server's client id".into(),
            ));
        }
        if claims.sub.is_empty() {
            return Err(AuthError::Invalid("token has an empty sub".into()));
        }

        let now_secs = i64::try_from(self.clock.now_ms() / 1000).unwrap_or(i64::MAX);
        let leeway = i64::try_from(self.config.leeway_secs).unwrap_or(0);
        // `exp` is mandatory: a token with no expiry is a permanent credential.
        let exp = claims
            .exp
            .ok_or_else(|| AuthError::Invalid("token has no exp".into()))?;
        if now_secs - leeway >= exp {
            return Err(AuthError::Expired);
        }
        if let Some(nbf) = claims.nbf {
            if now_secs + leeway < nbf {
                return Err(AuthError::Invalid("token is not valid yet (nbf)".into()));
            }
        }

        // `exp` is the session's deadline, not merely an admission check. It
        // was validated here and then dropped on the floor, which is precisely
        // why a sync session could outlive its own credential; it now travels
        // with the subject. The comparison above already rejected anything at
        // or before `now`, so `exp` is positive and the conversion is exact.
        let expires_at_ms = u64::try_from(exp).unwrap_or(0).saturating_mul(1_000);

        Ok(Verified {
            subject: Subject {
                issuer: claims.iss,
                subject: claims.sub,
                email: claims.email,
                device_id: claims.device_id,
            },
            step_up: StepUp {
                acr: claims.acr,
                amr: claims.amr.into_vec(),
                // A negative `auth_time` is not "the epoch": it is a claim
                // this server cannot read, and dropping it is what keeps the
                // absent case and the nonsensical case on the same side of
                // the gate — which is the closed one.
                auth_time_secs: claims.auth_time.and_then(|t| u64::try_from(t).ok()),
            },
            expires_at_ms: Some(expires_at_ms),
        })
    }
}

/// Map a JWK `alg` value onto the signing algorithms we accept.
fn key_alg_to_alg(k: jsonwebtoken::jwk::KeyAlgorithm) -> Option<Algorithm> {
    use jsonwebtoken::jwk::KeyAlgorithm as K;
    Some(match k {
        K::RS256 => Algorithm::RS256,
        K::RS384 => Algorithm::RS384,
        K::RS512 => Algorithm::RS512,
        K::PS256 => Algorithm::PS256,
        K::PS384 => Algorithm::PS384,
        K::PS512 => Algorithm::PS512,
        K::ES256 => Algorithm::ES256,
        K::ES384 => Algorithm::ES384,
        K::EdDSA => Algorithm::EdDSA,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symmetric_algorithms_are_not_verifiable() {
        for alg in [Algorithm::HS256, Algorithm::HS384, Algorithm::HS512] {
            assert!(
                !is_supported_alg(alg),
                "{alg:?} would treat the public JWKS as an HMAC secret"
            );
        }
        assert!(is_supported_alg(Algorithm::RS256));
        assert!(is_supported_alg(Algorithm::ES256));
    }

    /// `amr` in both the shapes issuers actually send.
    #[test]
    fn amr_reads_the_array_and_the_bare_string() {
        let one: Amr = serde_json::from_str(r#""pwd""#).unwrap();
        assert_eq!(one.into_vec(), vec!["pwd".to_owned()]);
        let many: Amr = serde_json::from_str(r#"["pwd","otp"]"#).unwrap();
        assert_eq!(many.into_vec(), vec!["pwd".to_owned(), "otp".to_owned()]);
        assert!(Amr::Absent.into_vec().is_empty());
    }

    #[test]
    fn audience_matches_string_and_array_forms() {
        let one: Audience = serde_json::from_str(r#""client-a""#).unwrap();
        assert!(one.contains("client-a"));
        assert!(!one.contains("client-b"));
        let many: Audience = serde_json::from_str(r#"["client-a","client-b"]"#).unwrap();
        assert!(many.contains("client-b"));
        assert!(!many.contains("client-c"));
        assert!(!Audience::Absent.contains("client-a"));
    }

    /// A token with no `kid` may only resolve when the issuer publishes exactly
    /// one key — otherwise the client picks its own verification key.
    #[test]
    fn kidless_tokens_do_not_resolve_against_a_multi_key_set() {
        let set: JwkSet = serde_json::from_str(
            r#"{"keys":[
                {"kty":"RSA","kid":"a","n":"AQAB","e":"AQAB"},
                {"kty":"RSA","kid":"b","n":"AQAB","e":"AQAB"}
            ]}"#,
        )
        .unwrap();
        assert!(find_key(&set, None).is_none());
        assert!(find_key(&set, Some("a")).is_some());
        assert!(find_key(&set, Some("zzz")).is_none());
    }
}
