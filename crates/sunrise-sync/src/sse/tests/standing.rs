//! What a restored relay forgot: the questions, and a revocation told again
//! (ADR-0086 §6, §7).

use super::*;
use crate::transport::{DeviceStanding, ToldRevocation};

const A: [u8; 16] = [0xaa; 16];
const B: [u8; 16] = [0xbb; 16];

fn standings(of: &[([u8; 16], &str)]) -> String {
    let devices: Vec<_> = of
        .iter()
        .map(|(id, standing)| {
            let id = sunrise_id::crockford::encode_bytes(id);
            format!(r#"{{"vault_device_id":"{id}","standing":"{standing}"}}"#)
        })
        .collect();
    format!(r#"{{"devices":[{}]}}"#, devices.join(","))
}

const TOLD: ToldRevocation = ToldRevocation {
    device_id: A,
    device_key: None,
    revoked_by: [1; 32],
    revoked_at_ms: 5,
    stream_id: [0; 16],
    maker: B,
    seen_seq: u64::MAX,
};

#[tokio::test]
async fn each_question_is_put_and_its_answer_read() {
    let missing = format!(r#"{{"missing":["blb_{}"]}}"#, hex::encode(B));
    let relay = relay::start(vec![
        relay::Canned::json(200, &standings(&[(A, "revoked"), (B, "unknown")])),
        relay::Canned::json(200, r#"{"revoked":false}"#),
        relay::Canned::json(200, &missing),
    ])
    .await;
    let mut t = dial(&relay);
    let answer = t.device_standings(&[A, B]).await.expect("an answer");
    let want = [(A, DeviceStanding::Revoked), (B, DeviceStanding::Unknown)];
    assert_eq!(answer, want.into());
    assert!(!t.tell_revocation(&TOLD).await.expect("an answer"));
    assert_eq!(t.blobs_missing(&[A, B]).await.expect("an answer"), [B]);

    let seen = relay.seen();
    let id = sunrise_id::crockford::encode_bytes(&A);
    let paths: Vec<_> = seen.iter().map(|r| r.path.clone()).collect();
    assert_eq!(
        paths,
        [
            "/api/v1/devices/standing".to_owned(),
            format!("/api/v1/devices/by-vault-id/{id}/revocation"),
            "/api/v1/blobs/missing".to_owned(),
        ]
    );
}

/// Read as "not known", a device left out would be revoked for nothing.
#[tokio::test]
async fn a_device_left_out_is_no_answer() {
    for answer in [
        standings(&[(A, "active")]),
        standings(&[(A, "active"), (B, "asleep")]),
        "{}".to_owned(),
    ] {
        let relay = relay::start(vec![relay::Canned::json(200, &answer)]).await;
        let err = dial(&relay).device_standings(&[A, B]).await.unwrap_err();
        assert!(matches!(err, TransportError::Protocol(_)), "{err}");
    }
}

/// A relay from before the routes answers `404`, or `405` where another method
/// has the path. Its own `404`, that it has no such device, is a refusal.
#[tokio::test]
async fn an_older_relay_is_told_from_one_that_refuses() {
    let gone = r#"{"code":"NOT_FOUND"}"#;
    let relay = relay::start(vec![
        relay::Canned::json(405, gone),
        relay::Canned::json(404, gone),
        relay::Canned::json(405, gone),
        relay::Canned::json(404, r#"{"code":"DEVICE_NOT_FOUND"}"#),
    ])
    .await;
    let mut t = dial(&relay);
    let errors = [
        t.device_standings(&[A]).await.unwrap_err(),
        t.tell_revocation(&TOLD).await.unwrap_err(),
        t.blobs_missing(&[A]).await.unwrap_err(),
    ];
    for err in errors {
        assert!(matches!(err, TransportError::Unsupported), "{err}");
    }
    let err = t.tell_revocation(&TOLD).await.unwrap_err();
    assert!(!matches!(err, TransportError::Unsupported), "{err}");
}

/// More than one request may name go in several, and none is lost.
#[tokio::test]
async fn many_are_asked_about_in_several_requests() {
    let ids: Vec<[u8; 16]> = (0..257_u128).map(u128::to_be_bytes).collect();
    let answer = |ids: &[[u8; 16]]| {
        let all: Vec<_> = ids.iter().map(|id| (*id, "active")).collect();
        relay::Canned::json(200, &standings(&all))
    };
    let none = || relay::Canned::json(200, r#"{"missing":[]}"#);
    let relay = relay::start(vec![
        answer(&ids[..256]),
        answer(&ids[256..]),
        none(),
        none(),
        none(),
    ])
    .await;
    let mut t = dial(&relay);
    let standings = t.device_standings(&ids).await.expect("answers");
    assert_eq!(standings.len(), 257);
    assert!(t.blobs_missing(&ids).await.expect("answers").is_empty());
    assert_eq!(relay.seen().len(), 5);
}
