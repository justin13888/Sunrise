//! The limiter through the real router: the per-address groups, the
//! failed-auth budget, the trusted-proxy resolution, and the wire contract.
//!
//! Every test drives an injected clock, so a refill is a value and nothing
//! sleeps.

use crate::api::error::codes;
use crate::api::testing::{code_of, Client, Res, BEARER};
use crate::config::LimitsConfig;
use crate::state::{Clock, ServerState};
use crate::{ServerConfig, StaticVerifier, Subject};
use kynos::http::body::Body;
use kynos::http::{HeaderName, HeaderValue, Method, Request, StatusCode};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const T0_MS: u64 = 1_704_067_200_000;

#[derive(Debug)]
struct TestClock(AtomicU64);

impl Clock for TestClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

impl TestClock {
    fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

/// A socket peer, in the `Option` every send helper takes: `None` is a request
/// that arrived on no socket.
#[allow(clippy::unnecessary_wraps)]
fn peer(addr: &str) -> Option<SocketAddr> {
    Some(SocketAddr::new(addr.parse().expect("an address"), 40_000))
}

/// A client with a hand-moved clock, `hops` trusted
/// proxies, and `limits`.
fn client_with(hops: u8, limits: LimitsConfig) -> (Client, Arc<TestClock>) {
    let clock = Arc::new(TestClock(AtomicU64::new(T0_MS)));
    let config = ServerConfig {
        trusted_proxy_hops: hops,
        limits,
        ..ServerConfig::default()
    };
    let state = ServerState::with_clock(config, clock.clone()).with_verifier(Arc::new(
        StaticVerifier::default().with("test", Subject::new("https://idp.example", "alice")),
    ));
    (Client::from_state(state), clock)
}

fn tight() -> LimitsConfig {
    LimitsConfig {
        meta_per_min: 3,
        failed_auth_per_5min: 2,
        ..LimitsConfig::default()
    }
}

async fn meta_from(client: &Client, from: Option<SocketAddr>, headers: &[(&str, &str)]) -> Res {
    client
        .send_from(from, Method::GET, "/api/v1/meta", None, None, headers)
        .await
}

/// `GET /api/v1/meta` from a proxy at `127.0.0.1` that sent these raw
/// `X-Forwarded-For` lines.
async fn meta_via_proxy(client: &Client, lines: &[&[u8]]) -> kynos::http::Response {
    let mut request = Request::new(Body::empty());
    *request.uri_mut() = "/api/v1/meta".parse().unwrap();
    for line in lines {
        request.headers_mut().append(
            HeaderName::from_static("x-forwarded-for"),
            HeaderValue::from_bytes(line).unwrap(),
        );
    }
    request
        .extensions_mut()
        .insert(kynos::extract::connection::Connection::from_peer(
            SocketAddr::from(([127, 0, 0, 1], 40_000)),
            SocketAddr::from(([127, 0, 0, 1], 8443)),
        ));
    client.call(request).await
}

/// Admissions until the first refusal, from `from`.
async fn admitted_from(client: &Client, from: Option<SocketAddr>, headers: &[(&str, &str)]) -> u32 {
    let mut n = 0;
    for _ in 0..10 {
        if meta_from(client, from, headers).await.status == StatusCode::TOO_MANY_REQUESTS {
            return n;
        }
        n += 1;
    }
    n
}

fn retry_after(res: &Res) -> u64 {
    res.headers
        .get("retry-after")
        .expect("a 429 carries Retry-After")
        .to_str()
        .unwrap()
        .parse()
        .expect("whole seconds")
}

/// A group trips at its documented threshold, and the refusal is the wire
/// contract: `429`, `RATE_LIMITED`, and a `Retry-After` in whole seconds.
#[tokio::test]
async fn a_group_trips_at_its_threshold_with_the_documented_refusal() {
    let (client, _) = client_with(0, tight());
    let a = peer("198.51.100.1");
    for _ in 0..3 {
        meta_from(&client, a, &[])
            .await
            .assert_status(StatusCode::OK);
    }
    let refused = meta_from(&client, a, &[]).await;
    refused.assert_status(StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(code_of(&refused), codes::RATE_LIMITED);
    assert_eq!(
        refused.json()["type"],
        "https://sunrise.app/problems/rate-limited"
    );
    assert_eq!(
        retry_after(&refused),
        20,
        "one unit of 3/min is back in 20 s"
    );
}

/// Waiting exactly `Retry-After` is admitted; a moment less is not.
#[tokio::test]
async fn retry_after_is_honest() {
    let (client, clock) = client_with(0, tight());
    let a = peer("198.51.100.1");
    for _ in 0..3 {
        meta_from(&client, a, &[]).await;
    }
    let refused = meta_from(&client, a, &[]).await;
    let wait = retry_after(&refused) * 1_000;

    clock.advance(wait - 1);
    meta_from(&client, a, &[])
        .await
        .assert_status(StatusCode::TOO_MANY_REQUESTS);
    clock.advance(1);
    meta_from(&client, a, &[])
        .await
        .assert_status(StatusCode::OK);
}

/// Two clients, two buckets; two groups, two buckets.
#[tokio::test]
async fn addresses_and_groups_are_independent() {
    let (client, _) = client_with(0, tight());
    assert_eq!(admitted_from(&client, peer("198.51.100.1"), &[]).await, 3);
    assert_eq!(
        admitted_from(&client, peer("198.51.100.2"), &[]).await,
        3,
        "a second address has its own bucket"
    );
    client
        .send_from(
            peer("198.51.100.1"),
            Method::GET,
            "/api/v1/health",
            None,
            None,
            &[],
        )
        .await
        .assert_status(StatusCode::OK);
}

/// Every refusal is counted under bounded labels: the route template and the
/// scope, never the address.
#[tokio::test]
async fn a_refusal_is_counted_by_endpoint_and_scope() {
    let (client, _) = client_with(0, tight());
    admitted_from(&client, peer("198.51.100.1"), &[]).await;
    assert_eq!(
        client.metrics.get_with(
            "sunrise_ratelimit_rejected_total",
            &[
                ("endpoint", "/api/v1/meta"),
                ("scope", "ip"),
                ("reason", "meta")
            ]
        ),
        1
    );
    assert!(
        !client.metrics.render().contains("198.51.100"),
        "no address reaches a label"
    );
}

/// **A forwarding header from an untrusted peer is ignored.** With no proxy
/// trusted, a client rotating `X-Forwarded-For` still counts against its own
/// socket address.
#[tokio::test]
async fn a_spoofed_forwarding_header_from_an_untrusted_peer_is_ignored() {
    let (client, _) = client_with(0, tight());
    let a = peer("198.51.100.1");
    for i in 0..3 {
        let xff = format!("203.0.113.{i}");
        meta_from(&client, a, &[("x-forwarded-for", &xff)])
            .await
            .assert_status(StatusCode::OK);
    }
    meta_from(&client, a, &[("x-forwarded-for", "203.0.113.99")])
        .await
        .assert_status(StatusCode::TOO_MANY_REQUESTS);
    meta_from(&client, a, &[("forwarded", "for=203.0.113.98")])
        .await
        .assert_status(StatusCode::TOO_MANY_REQUESTS);
}

/// **A trusted chain resolves to the client.** Two clients behind one trusted
/// proxy get two buckets, and a client prepending its own forged hop does not
/// move to a third: the address the proxy wrote is the client.
#[tokio::test]
async fn a_trusted_proxy_chain_resolves_to_the_client() {
    let (client, _) = client_with(1, tight());
    let proxy = peer("127.0.0.1");

    assert_eq!(
        admitted_from(&client, proxy, &[("x-forwarded-for", "198.51.100.1")]).await,
        3
    );
    assert_eq!(
        admitted_from(&client, proxy, &[("x-forwarded-for", "198.51.100.2")]).await,
        3,
        "the second client is not the proxy's bucket"
    );
    meta_from(
        &client,
        proxy,
        &[("x-forwarded-for", "203.0.113.7, 198.51.100.1")],
    )
    .await
    .assert_status(StatusCode::TOO_MANY_REQUESTS);
    // RFC 7239's own field is not read, even from a trusted proxy: the shipped
    // proxies write `X-Forwarded-For` and pass `Forwarded` through from the
    // client. So this is the proxy's own request, whose bucket is untouched,
    // and not the exhausted `198.51.100.2` it names.
    meta_from(&client, proxy, &[("forwarded", "for=198.51.100.2")])
        .await
        .assert_status(StatusCode::OK);
}

/// Two proxies deep, the client is the entry the outer one wrote: the inner
/// one's entry is the outer proxy, and anything further left is the client's.
#[tokio::test]
async fn a_second_proxy_is_a_second_hop() {
    let (client, _) = client_with(2, tight());
    let inner = peer("10.0.0.7");
    let from = |forged: &str, client: &str| format!("{forged}, {client}, 10.0.0.6");
    for i in 0..3 {
        let xff = from(&format!("203.0.113.{i}"), "198.51.100.1");
        meta_from(&client, inner, &[("x-forwarded-for", &xff)])
            .await
            .assert_status(StatusCode::OK);
    }
    let xff = from("203.0.113.99", "198.51.100.1");
    meta_from(&client, inner, &[("x-forwarded-for", &xff)])
        .await
        .assert_status(StatusCode::TOO_MANY_REQUESTS);
    let xff = from("203.0.113.99", "198.51.100.2");
    meta_from(&client, inner, &[("x-forwarded-for", &xff)])
        .await
        .assert_status(StatusCode::OK);
}

/// **A client on a private address cannot forge another one.** The proxy and
/// the client are both in `10.0.0.0/8`, as a pod, a VPN peer and a LAN client
/// behind a Gateway are. Trusting that range by address made the client's own
/// entry look like one more proxy, so the entry it forged in front of it was
/// believed and it chose its own bucket on every request. Hops are counted, so
/// only the entry the proxy itself wrote is read.
#[tokio::test]
async fn a_client_on_a_private_address_cannot_forge_another_one() {
    let (client, _) = client_with(1, tight());
    let proxy = peer("10.0.0.7");
    for i in 0..3 {
        let xff = format!("203.0.113.{i}, 10.9.9.9");
        meta_from(&client, proxy, &[("x-forwarded-for", &xff)])
            .await
            .assert_status(StatusCode::OK);
    }
    meta_from(
        &client,
        proxy,
        &[("x-forwarded-for", "203.0.113.99, 10.9.9.9")],
    )
    .await
    .assert_status(StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        admitted_from(&client, proxy, &[("x-forwarded-for", "10.9.9.10")]).await,
        3,
        "the next client behind the proxy has a bucket of its own"
    );
}

/// **An unreadable byte does not hide the proxy's entry.** The two shapes that
/// once did: joined to the client's line, as nginx joins it, which counted the
/// client as the proxy; and with a clean line in front, which counted it as
/// whatever address that line named.
#[tokio::test]
async fn an_unreadable_byte_does_not_hide_the_proxys_entry() {
    let (client, _) = client_with(1, tight());
    let shapes: [&[&[u8]]; 3] = [
        &[b"198.51.100.1"],
        &[b"\xe9, 198.51.100.1"],
        &[b"203.0.113.9", b"\xe9, 198.51.100.1"],
    ];
    // One admission each: the three share the client's bucket, and spend it.
    for lines in shapes {
        assert_eq!(
            meta_via_proxy(&client, lines).await.status(),
            StatusCode::OK
        );
    }
    for lines in shapes {
        assert_eq!(
            meta_via_proxy(&client, lines).await.status(),
            StatusCode::TOO_MANY_REQUESTS
        );
    }
    for untouched in [b"127.0.0.1".as_slice(), b"203.0.113.9"] {
        assert_eq!(
            meta_via_proxy(&client, &[untouched]).await.status(),
            StatusCode::OK
        );
    }
}

/// Past its failed-auth budget an address is refused on authenticated routes
/// before its bearer is verified — a good bearer included — while other
/// addresses and the unauthenticated routes are untouched.
#[tokio::test]
async fn failed_auth_is_refused_before_the_verifier_runs() {
    let (client, _) = client_with(0, tight());
    let a = peer("198.51.100.1");
    let me = |from, bearer| {
        let client = &client;
        async move {
            client
                .send_from(from, Method::GET, "/api/v1/accounts/me", bearer, None, &[])
                .await
        }
    };

    for _ in 0..2 {
        me(a, Some("Bearer forged"))
            .await
            .assert_status(StatusCode::UNAUTHORIZED);
    }
    let refused = me(a, Some(BEARER)).await;
    refused.assert_status(StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(code_of(&refused), codes::RATE_LIMITED);
    assert!(retry_after(&refused) > 0);

    assert_ne!(
        me(peer("198.51.100.2"), Some(BEARER)).await.status,
        StatusCode::TOO_MANY_REQUESTS,
        "another address is unaffected"
    );
    meta_from(&client, a, &[])
        .await
        .assert_status(StatusCode::OK);
    assert_eq!(
        client.metrics.get_with(
            "sunrise_ratelimit_rejected_total",
            &[
                ("endpoint", "/api/v1/accounts/me"),
                ("scope", "ip"),
                ("reason", "failed_auth")
            ]
        ),
        1
    );
}

/// A verifier whose issuer is down for one bearer and fine for the rest.
#[derive(Debug)]
struct IssuerDownFor(&'static str);

#[async_trait::async_trait]
impl crate::auth::TokenVerifier for IssuerDownFor {
    async fn verify(&self, bearer: &str) -> Result<crate::auth::Verified, crate::auth::AuthError> {
        if bearer == self.0 {
            return Err(crate::auth::AuthError::Transport(
                "connect to https://idp.example timed out".to_owned(),
            ));
        }
        StaticVerifier::default()
            .with("test", Subject::new("https://idp.example", "alice"))
            .verify(bearer)
            .await
    }
}

/// An issuer that cannot be reached is `503 IDP_UNAVAILABLE`, and costs the
/// caller nothing against its failed-auth budget: a client retrying through
/// an IdP outage is not locked out with a `429` once the issuer is back.
#[tokio::test]
async fn an_unreachable_issuer_is_a_503_that_charges_no_failed_auth() {
    let clock = Arc::new(TestClock(AtomicU64::new(T0_MS)));
    let config = ServerConfig {
        limits: tight(),
        ..ServerConfig::default()
    };
    let state = ServerState::with_clock(config, clock)
        .with_verifier(Arc::new(IssuerDownFor("while-the-idp-is-down")));
    let client = Client::from_state(state);
    let a = peer("198.51.100.1");

    // Twice the failed-auth budget of two.
    for _ in 0..4 {
        let res = client
            .send_from(
                a,
                Method::GET,
                "/api/v1/accounts/me",
                Some("Bearer while-the-idp-is-down"),
                None,
                &[],
            )
            .await;
        res.assert_status(StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(code_of(&res), codes::IDP_UNAVAILABLE);
    }
    let after = client
        .send_from(
            a,
            Method::GET,
            "/api/v1/accounts/me",
            Some(BEARER),
            None,
            &[],
        )
        .await;
    assert_ne!(
        after.status,
        StatusCode::TOO_MANY_REQUESTS,
        "the outage must not have spent the address's failed-auth budget"
    );
}

/// `enabled = false` turns every limit off.
#[tokio::test]
async fn disabled_limits_refuse_nothing() {
    let (client, _) = client_with(
        0,
        LimitsConfig {
            enabled: false,
            ..tight()
        },
    );
    assert_eq!(admitted_from(&client, peer("198.51.100.1"), &[]).await, 10);
}

/// **The `429` is in the description of every operation**, with the
/// `Retry-After` it promises — so a generated client knows to expect it
/// everywhere the limiter can send it, which is everywhere.
#[test]
fn every_operation_describes_the_refusal() {
    let doc = crate::api::document().expect("the router must describe");
    let v: serde_json::Value =
        serde_json::from_str(&doc.to_json().expect("serializes")).expect("valid JSON");
    for (path, item) in v["paths"].as_object().expect("paths") {
        for (method, op) in item.as_object().expect("a path item") {
            let refusal = &op["responses"]["429"];
            assert!(refusal.is_object(), "{method} {path} must describe 429");
            assert_eq!(
                refusal["headers"]["Retry-After"]["required"],
                serde_json::json!(true),
                "{method} {path} must describe Retry-After"
            );
        }
    }
}
