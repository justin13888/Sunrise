//! OIDC discovery: `{issuer}/.well-known/openid-configuration`.
//!
//! Only the three fields the authorization-code flow needs are read. The rest
//! of the document is ignored rather than modelled, so an issuer that adds a
//! field does not break login — the same forward-compatibility posture the op
//! envelope takes (`docs/10-cross-cutting/protocol-versioning.md`).

use std::sync::Arc;

use serde::Deserialize;

use crate::error::LoginError;
use crate::http::HttpClient;

/// The endpoints a login needs, as the issuer advertises them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderMetadata {
    /// The issuer's own canonical identifier, as it states it.
    pub issuer: String,
    /// Where the browser is sent.
    pub authorization_endpoint: String,
    /// Where the authorization code is exchanged.
    pub token_endpoint: String,
}

#[derive(Deserialize)]
struct RawMetadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
}

/// Strip a trailing slash so `https://idp.example` and `https://idp.example/`
/// compare equal. The server's verifier normalizes the same way, and the two
/// must agree or a token minted for a configured issuer would fail `iss`
/// checking on cosmetics.
fn normalize(issuer: &str) -> &str {
    issuer.trim_end_matches('/')
}

/// The discovery URL for an issuer.
#[must_use]
pub fn discovery_url(issuer: &str) -> String {
    format!("{}/.well-known/openid-configuration", normalize(issuer))
}

/// Fetch and validate the issuer's metadata.
///
/// # Errors
/// [`LoginError::Provider`] if the issuer is not `https://`, if the document
/// names a different issuer than the one configured, or if an endpoint it
/// advertises is not `https://`. [`LoginError::Transport`] or
/// [`LoginError::Malformed`] for a failed or unparseable fetch.
pub async fn discover(
    http: &Arc<dyn HttpClient>,
    issuer: &str,
) -> Result<ProviderMetadata, LoginError> {
    if !issuer.starts_with("https://") {
        return Err(LoginError::Provider(format!(
            "OIDC issuer must be https://, got {issuer}"
        )));
    }
    let url = discovery_url(issuer);
    let req = http::Request::builder()
        .method(http::Method::GET)
        .uri(&url)
        .header(http::header::ACCEPT, "application/json")
        .body(Vec::new())
        .map_err(|e| LoginError::Provider(format!("build discovery request: {e}")))?;

    let res = http.call(req).await?;
    if !res.status().is_success() {
        return Err(LoginError::Transport(format!(
            "discovery at {url} returned HTTP {}",
            res.status().as_u16()
        )));
    }
    let raw: RawMetadata = serde_json::from_slice(res.body())
        .map_err(|e| LoginError::Malformed(format!("discovery document: {e}")))?;

    // The issuer-mix-up defence, and the reason this is not just a struct
    // fetch. A document served from one issuer's well-known path that claims
    // to *be* another issuer is how a malicious or misconfigured provider
    // redirects a login at a token endpoint the operator never chose.
    if normalize(&raw.issuer) != normalize(issuer) {
        return Err(LoginError::Provider(format!(
            "discovery document at {url} claims issuer {:?}, which is not the configured issuer",
            raw.issuer
        )));
    }
    for (name, endpoint) in [
        ("authorization_endpoint", &raw.authorization_endpoint),
        ("token_endpoint", &raw.token_endpoint),
    ] {
        if !endpoint.starts_with("https://") {
            return Err(LoginError::Provider(format!(
                "issuer advertises a non-HTTPS {name}: {endpoint}"
            )));
        }
    }

    Ok(ProviderMetadata {
        issuer: raw.issuer,
        authorization_endpoint: raw.authorization_endpoint,
        token_endpoint: raw.token_endpoint,
    })
}

/// The relay's unauthenticated meta document, relative to its origin.
pub const SERVER_META_PATH: &str = "/api/v1/meta";

/// What a relay publishes about the identity provider it trusts, read from
/// `GET /api/v1/meta` (`sunrise-server`'s `api::meta`).
///
/// Both are `None` on a relay that runs without OIDC (self-host mode), and a
/// client that finds them so has nothing to sign in to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerSignIn {
    /// The issuer the relay verifies bearers against.
    pub issuer: Option<String>,
    /// The client id the relay requires bearers to be audienced to.
    pub client_id: Option<String>,
}

/// The issuer and client id a login runs with, once every source is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcSettings {
    /// The issuer URL.
    pub issuer: String,
    /// The client id.
    pub client_id: String,
}

/// Which setting no source supplied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingSetting {
    /// No issuer was set, and the server published none.
    Issuer,
    /// No client id was set, and the server published none.
    ClientId,
}

#[derive(Deserialize)]
struct RawServerMeta {
    #[serde(default)]
    oidc_issuer: Option<String>,
    #[serde(default)]
    oidc_client_id: Option<String>,
}

/// A value that is set: present and not blank, trimmed.
fn set(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

/// Whether a login with these explicit settings needs the server's meta.
///
/// Only when one of them is unset: an explicit pair is used as it stands, and
/// the server is never asked.
#[must_use]
pub fn needs_server_sign_in(issuer: Option<&str>, client_id: Option<&str>) -> bool {
    set(issuer).is_none() || set(client_id).is_none()
}

/// The settings a login runs with: each explicit value where one is set, and
/// what the server published for the rest.
///
/// Per field, so an override of the issuer alone still takes the client id
/// the server names. Blank is the same as unset, on both sides.
///
/// # Errors
/// The first setting neither source supplies, issuer before client id.
pub fn resolve_sign_in(
    issuer: Option<&str>,
    client_id: Option<&str>,
    published: Option<&ServerSignIn>,
) -> Result<OidcSettings, MissingSetting> {
    let from_server = |pick: fn(&ServerSignIn) -> Option<&String>| {
        published.and_then(|p| set(pick(p).map(String::as_str)))
    };
    let issuer = set(issuer)
        .or_else(|| from_server(|p| p.issuer.as_ref()))
        .ok_or(MissingSetting::Issuer)?;
    let client_id = set(client_id)
        .or_else(|| from_server(|p| p.client_id.as_ref()))
        .ok_or(MissingSetting::ClientId)?;
    Ok(OidcSettings {
        issuer: issuer.to_owned(),
        client_id: client_id.to_owned(),
    })
}

/// The meta URL for a relay origin.
#[must_use]
pub fn server_meta_url(server: &str) -> String {
    format!("{}{SERVER_META_PATH}", server.trim().trim_end_matches('/'))
}

/// Read what the relay at `server` publishes about its identity provider.
///
/// `server` is the relay origin a client already dials. The document is
/// unauthenticated on purpose (a fresh client has no token yet), so what
/// makes its answer trustworthy is the TLS the relay is reached over, and
/// the fetch is `https://` only. The issuer it names is still held to
/// [`discover`]'s rules before a login uses it.
///
/// # Errors
/// [`LoginError::Provider`] if `server` is not `https://`,
/// [`LoginError::Transport`] for a failed fetch or a non-2xx answer, and
/// [`LoginError::Malformed`] for a body that is not the meta document.
pub async fn fetch_server_sign_in(
    http: &Arc<dyn HttpClient>,
    server: &str,
) -> Result<ServerSignIn, LoginError> {
    let url = server_meta_url(server);
    if !url.starts_with("https://") {
        return Err(LoginError::Provider(format!(
            "the server must be https:// to read its sign-in settings, got {}",
            server.trim()
        )));
    }
    let req = http::Request::builder()
        .method(http::Method::GET)
        .uri(&url)
        .header(http::header::ACCEPT, "application/json")
        .body(Vec::new())
        .map_err(|e| LoginError::Provider(format!("build meta request: {e}")))?;

    let res = http.call(req).await?;
    if !res.status().is_success() {
        return Err(LoginError::Transport(format!(
            "{url} returned HTTP {}",
            res.status().as_u16()
        )));
    }
    let raw: RawServerMeta = serde_json::from_slice(res.body())
        .map_err(|e| LoginError::Malformed(format!("server meta: {e}")))?;
    Ok(ServerSignIn {
        issuer: raw.oidc_issuer.filter(|v| !v.trim().is_empty()),
        client_id: raw.oidc_client_id.filter(|v| !v.trim().is_empty()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{CallFuture, Request};
    use std::sync::Mutex;

    /// A server that answers every request with one status and body, and
    /// records the URLs it was asked for.
    #[derive(Debug)]
    struct FakeServer {
        status: u16,
        body: String,
        asked: Mutex<Vec<String>>,
    }

    impl FakeServer {
        fn new(status: u16, body: &str) -> Arc<Self> {
            Arc::new(Self {
                status,
                body: body.to_owned(),
                asked: Mutex::new(Vec::new()),
            })
        }
    }

    impl HttpClient for FakeServer {
        fn call(&self, request: Request) -> CallFuture {
            self.asked.lock().unwrap().push(request.uri().to_string());
            let res = http::Response::builder()
                .status(self.status)
                .body(self.body.clone().into_bytes())
                .unwrap();
            Box::pin(async move { Ok(res) })
        }
    }

    fn published(issuer: Option<&str>, client_id: Option<&str>) -> ServerSignIn {
        ServerSignIn {
            issuer: issuer.map(str::to_owned),
            client_id: client_id.map(str::to_owned),
        }
    }

    #[test]
    fn the_meta_url_is_beside_the_origin() {
        assert_eq!(
            server_meta_url("https://relay.example/"),
            "https://relay.example/api/v1/meta"
        );
        assert_eq!(
            server_meta_url(" https://relay.example:8443 "),
            "https://relay.example:8443/api/v1/meta"
        );
    }

    #[test]
    fn an_explicit_pair_never_needs_the_server() {
        assert!(!needs_server_sign_in(Some("https://id"), Some("c")));
        assert!(needs_server_sign_in(Some("https://id"), None));
        assert!(needs_server_sign_in(None, Some("c")));
        assert!(
            needs_server_sign_in(Some("  "), Some("c")),
            "blank is unset"
        );
    }

    #[test]
    fn explicit_settings_override_the_server_per_field() {
        let p = published(Some("https://published"), Some("published-client"));
        assert_eq!(
            resolve_sign_in(None, None, Some(&p)),
            Ok(OidcSettings {
                issuer: "https://published".into(),
                client_id: "published-client".into(),
            })
        );
        assert_eq!(
            resolve_sign_in(Some(" https://mine "), Some(""), Some(&p)),
            Ok(OidcSettings {
                issuer: "https://mine".into(),
                client_id: "published-client".into(),
            })
        );
        assert_eq!(
            resolve_sign_in(None, Some("mine"), Some(&p)),
            Ok(OidcSettings {
                issuer: "https://published".into(),
                client_id: "mine".into(),
            })
        );
    }

    #[test]
    fn a_setting_no_source_supplies_is_named() {
        let none = ServerSignIn::default();
        assert_eq!(
            resolve_sign_in(None, None, Some(&none)),
            Err(MissingSetting::Issuer)
        );
        assert_eq!(
            resolve_sign_in(Some("https://id"), None, None),
            Err(MissingSetting::ClientId)
        );
        let blank = published(Some(" "), Some("c"));
        assert_eq!(
            resolve_sign_in(None, None, Some(&blank)),
            Err(MissingSetting::Issuer)
        );
    }

    #[tokio::test]
    async fn the_meta_document_yields_the_published_settings() {
        let server = FakeServer::new(
            200,
            r#"{"server_app_v":"0.1.0","oidc_issuer":"https://idp.example","oidc_client_id":"sunrise","capabilities":1}"#,
        );
        let http = server.clone() as Arc<dyn HttpClient>;
        let got = fetch_server_sign_in(&http, "https://relay.example/")
            .await
            .unwrap();
        assert_eq!(got, published(Some("https://idp.example"), Some("sunrise")));
        assert_eq!(
            server.asked.lock().unwrap().as_slice(),
            ["https://relay.example/api/v1/meta"]
        );
    }

    /// A self-host relay publishes `null` for both, and that is an answer,
    /// not a failure: the caller words "this server has no sign-in".
    #[tokio::test]
    async fn a_relay_without_oidc_publishes_nothing() {
        let http = FakeServer::new(200, r#"{"oidc_issuer":null,"oidc_client_id":null}"#)
            as Arc<dyn HttpClient>;
        let got = fetch_server_sign_in(&http, "https://relay.example")
            .await
            .unwrap();
        assert_eq!(got, ServerSignIn::default());
    }

    #[tokio::test]
    async fn a_plaintext_server_is_refused_before_any_request() {
        let server = FakeServer::new(200, "{}");
        let http = server.clone() as Arc<dyn HttpClient>;
        let err = fetch_server_sign_in(&http, "http://127.0.0.1:8443")
            .await
            .unwrap_err();
        assert!(matches!(err, LoginError::Provider(_)), "{err:?}");
        assert!(server.asked.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_failed_or_unreadable_answer_is_an_error() {
        let http = FakeServer::new(503, "down") as Arc<dyn HttpClient>;
        let err = fetch_server_sign_in(&http, "https://relay.example")
            .await
            .unwrap_err();
        assert!(matches!(err, LoginError::Transport(_)), "{err:?}");

        let http = FakeServer::new(200, "<html>") as Arc<dyn HttpClient>;
        let err = fetch_server_sign_in(&http, "https://relay.example")
            .await
            .unwrap_err();
        assert!(matches!(err, LoginError::Malformed(_)), "{err:?}");
    }
}
