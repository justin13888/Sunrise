//! The two calls that tell a restored relay of revocations again, through the
//! real router (ADR-0086 §6).

use crate::account_ns::account_key;
use crate::api::error::codes;
use crate::api::testing::{code_of, register_device, send_signed, Client, Res};
use crate::op_sig::device_id_of;
use crate::op_sig::tests::{frame, op as signed_op};
use crate::relay::FrameHead;
use crate::state::{Clock, ServerState};
use crate::ServerConfig;
use ed25519_dalek::SigningKey;
use kynos::http::StatusCode;
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

const PHONE: &str = "01J8ZQ7X9K3M5N7P9R1T3V5W7Y";
const LAPTOP: &str = "01J8ZQ7X9K3M5N7P9R1T3V5W80";
const DESKTOP: &str = "01J8ZQ7X9K3M5N7P9R1T3V5W82";

fn b64(key: &SigningKey) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key.verifying_key().as_bytes())
}

/// The relay's clock, moved by hand.
#[derive(Debug)]
struct HandClock(AtomicU64);

impl Clock for HandClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// A phone, the laptop that revoked it before the restore, and the desktop that
/// tells of it. The relay knows none of that.
struct Restored {
    client: Client,
    state: ServerState,
    clock: Arc<HandClock>,
    phone: (String, SigningKey),
    laptop: (String, SigningKey),
    desktop: (String, SigningKey),
}

impl Restored {
    async fn new() -> Self {
        let clock = Arc::new(HandClock(AtomicU64::new(1_800_000_000_000)));
        let state = ServerState::with_clock(ServerConfig::default(), clock.clone());
        let client = Client::from_state(state.clone());
        Self {
            phone: register_device(&client, 60, "phone", Some(PHONE)).await,
            laptop: register_device(&client, 61, "laptop", Some(LAPTOP)).await,
            desktop: register_device(&client, 62, "desktop", Some(DESKTOP)).await,
            client,
            state,
            clock,
        }
    }

    async fn send(
        &self,
        by: &(String, SigningKey),
        path: impl AsRef<str>,
        body: serde_json::Value,
    ) -> Res {
        send_signed(
            &self.client,
            "POST",
            path.as_ref(),
            &by.0,
            &by.1,
            Some(&body),
        )
        .await
    }

    /// Put `op` in the log of the vault-meta stream, as a relay did that looked
    /// at no more of it than its header.
    async fn in_log(&self, op: Vec<u8>) {
        let (id, key) = &self.phone;
        let me = send_signed(&self.client, "GET", "/api/v1/accounts/me", id, key, None).await;
        let account = me.json()["identity_id"].as_str().unwrap().to_owned();
        let header = sunrise_cbor::decode_envelope_header(&op).unwrap();
        let head = [FrameHead {
            device_id: header.device_id,
            max_seq: header.seq,
        }];
        let frame = frame(header.stream_id, vec![op]);
        let caps = crate::relay_log::DurableCaps::default();
        let key = (account_key(&account), header.stream_id);
        self.state
            .store
            .relay_append(
                &account,
                key,
                &frame,
                &head,
                1,
                None,
                0,
                self.client.clock_now_ms(),
                caps,
            )
            .await
            .unwrap();
    }

    fn revocation(&self, seen_seq: u64) -> serde_json::Value {
        json!({
            "device_pub_s": b64(&self.phone.1),
            "revoked_by": b64(&self.laptop.1),
            "revoked_at_ms": self.client.clock_now_ms() - 60_000,
            "stream_id": hex::encode([0; 16]),
            "device_id": hex::encode(id_in_log(&self.laptop.1)),
            "seen_seq": seen_seq,
        })
    }

    async fn standings(&self, ids: &[&str]) -> Vec<String> {
        let asked = json!({ "vault_device_ids": ids });
        let res = self
            .send(&self.desktop, "/api/v1/devices/standing", asked)
            .await;
        res.assert_status(StatusCode::OK);
        let body = res.json();
        let devices = body["devices"].as_array().expect("devices");
        let named: Vec<_> = devices
            .iter()
            .map(|d| d["vault_device_id"].as_str().unwrap())
            .collect();
        assert_eq!(named, ids);
        devices
            .iter()
            .map(|d| d["standing"].as_str().unwrap().to_owned())
            .collect()
    }

    /// Whether the phone is served.
    async fn phone_is_served(&self) -> bool {
        let (id, key) = &self.phone;
        let res = send_signed(&self.client, "GET", "/api/v1/accounts/me", id, key, None).await;
        res.status == StatusCode::OK
    }
}

/// The id `key`'s device writes ops under.
fn id_in_log(key: &SigningKey) -> [u8; 16] {
    device_id_of(key.verifying_key().as_bytes())
}

fn op(device: [u8; 16], seq: u64, key: &SigningKey) -> Vec<u8> {
    signed_op([0; 16], device, seq, key)
}

fn revocation_path(vault_id: &str) -> String {
    format!("/api/v1/devices/by-vault-id/{vault_id}/revocation")
}

/// A device that did not make the revocation tells of it, and the phone is
/// refused from then on. The one that made it is who has it undone.
#[tokio::test]
async fn a_revocation_is_told_again_by_a_device_that_did_not_make_it() {
    let it = Restored::new().await;
    let unheard = "01J8ZQ7X9K3M5N7P9R1T3V5W84";
    assert_eq!(it.standings(&[PHONE, unheard]).await, ["active", "unknown"]);
    for _ in 0..2 {
        let body = it.revocation(0);
        let res = it.send(&it.desktop, revocation_path(PHONE), body).await;
        res.assert_status(StatusCode::OK);
        assert_eq!(res.json()["revoked"], true);
        assert!(!it.phone_is_served().await);
        assert_eq!(it.standings(&[PHONE, LAPTOP]).await, ["revoked", "active"]);
    }
    assert_eq!(it.client.metrics.get("sunrise_devices_revoke_total"), 1);

    let reinstate = format!("/api/v1/devices/by-vault-id/{PHONE}/reinstate");
    let (id, key) = &it.desktop;
    let res = send_signed(&it.client, "POST", &reinstate, id, key, None).await;
    assert_eq!(code_of(&res), codes::DEVICE_NOT_REVOKER);
    let (id, key) = &it.laptop;
    let res = send_signed(&it.client, "POST", &reinstate, id, key, None).await;
    res.assert_status(StatusCode::NO_CONTENT);
    assert!(it.phone_is_served().await);
}

/// The laptop has written since, and may have taken it back.
#[tokio::test]
async fn a_device_that_is_behind_is_told_so_and_changes_nothing() {
    let it = Restored::new().await;
    let laptop = &it.laptop.1;
    it.in_log(op(id_in_log(laptop), 3, laptop)).await;
    for (seen, revoked) in [(2, false), (3, true)] {
        let body = it.revocation(seen);
        let res = it.send(&it.desktop, revocation_path(PHONE), body).await;
        res.assert_status(StatusCode::OK);
        assert_eq!(res.json()["revoked"], revoked);
        assert_eq!(it.phone_is_served().await, !revoked);
    }
}

/// The phone wrote an op in the laptop's name with a number no device reaches,
/// into the log of a relay that took it then. It is not the laptop's, whoever
/// signed it, and hides nothing.
#[tokio::test]
async fn an_op_another_device_forged_does_not_hold_the_revocation_up() {
    let it = Restored::new().await;
    let laptop = id_in_log(&it.laptop.1);
    it.in_log(op(laptop, u64::MAX, &it.phone.1)).await;
    it.in_log(op(laptop, 1 << 40, &it.desktop.1)).await;
    let body = it.revocation(0);
    let res = it.send(&it.desktop, revocation_path(PHONE), body).await;
    assert_eq!(res.json()["revoked"], true);
    assert!(!it.phone_is_served().await);
}

/// It knows what it wrote itself, whatever the log says.
#[tokio::test]
async fn the_device_that_revoked_is_never_behind() {
    let it = Restored::new().await;
    let laptop = &it.laptop.1;
    it.in_log(op(id_in_log(laptop), 3, laptop)).await;
    let body = it.revocation(0);
    let res = it.send(&it.laptop, revocation_path(PHONE), body).await;
    assert_eq!(res.json()["revoked"], true);
    assert!(!it.phone_is_served().await);
}

/// Not of itself, by either name; not in more devices than one
/// request may name; and not with an id or a key that cannot be one.
#[tokio::test]
async fn what_is_refused_changes_nothing() {
    let it = Restored::new().await;
    let body = it.revocation(0);
    let own = it.send(&it.phone, revocation_path(PHONE), body.clone());
    assert_eq!(code_of(&own.await), codes::AUTH_DEVICE_NOT_OWNER);
    let own_key = it.send(&it.phone, revocation_path(LAPTOP), body.clone());
    assert_eq!(code_of(&own_key.await), codes::AUTH_DEVICE_NOT_OWNER);
    let bad = it.send(&it.desktop, revocation_path("nonsense"), body.clone());
    bad.await.assert_status(StatusCode::BAD_REQUEST);
    for (field, value) in [
        ("revoked_by", "AAAA"),
        ("device_id", "zz"),
        // An id that is not that key's.
        ("device_id", "07070707070707070707070707070707"),
        ("stream_id", ""),
    ] {
        let mut body = body.clone();
        body[field] = json!(value);
        let bad = it.send(&it.desktop, revocation_path(PHONE), body);
        bad.await.assert_status(StatusCode::BAD_REQUEST);
    }
    for ids in [vec![PHONE; 257], vec!["nonsense"]] {
        let asked = json!({ "vault_device_ids": ids });
        let bad = it.send(&it.desktop, "/api/v1/devices/standing", asked);
        bad.await.assert_status(StatusCode::BAD_REQUEST);
    }
    assert!(it.phone_is_served().await);
}

/// A relay that asks for no device binding takes it unsigned, as it takes a
/// `DELETE`. A time ahead of the relay's own does not hold a reinstatement up.
#[tokio::test]
async fn an_unsigned_client_may_tell_it_too() {
    let it = Restored::new().await;
    let mut body = it.revocation(0);
    body["revoked_at_ms"] = json!(u64::MAX);
    let method = kynos::http::Method::POST;
    let path = revocation_path(PHONE);
    let res = it.client.send(method, &path, Some(&body)).await;
    res.assert_status(StatusCode::OK);
    assert!(!it.phone_is_served().await);

    it.clock.0.fetch_add(2_000, Ordering::SeqCst);
    let reinstate = format!("/api/v1/devices/by-vault-id/{PHONE}/reinstate");
    let (id, key) = &it.laptop;
    let res = send_signed(&it.client, "POST", &reinstate, id, key, None).await;
    res.assert_status(StatusCode::NO_CONTENT);
}
