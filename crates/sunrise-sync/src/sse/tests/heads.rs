//! `POST /sync/heads` against the loopback relay: what it asks, how its answer
//! is read, and which answers are not one.

use super::*;

const A: [u8; 16] = [0xaa; 16];
const B: [u8; 16] = [0xbb; 16];
const DEVICE: [u8; 16] = [0x0d; 16];

fn heads_of(streams: &[([u8; 16], &str)]) -> String {
    let streams: Vec<_> = streams
        .iter()
        .map(|(id, heads)| format!(r#"{{"stream_id":"{}","heads":[{heads}]}}"#, hex::encode(id)))
        .collect();
    format!(r#"{{"streams":[{}]}}"#, streams.join(","))
}

fn head(seq: &str) -> String {
    format!(r#"{{"device_id":"{}","seq":{seq}}}"#, hex::encode(DEVICE))
}

/// Every stream asked is in the answer, one with no op as an empty entry, and
/// the whole width of a `seq` is kept.
#[tokio::test]
async fn the_heads_of_each_stream_are_read() {
    let answer = heads_of(&[(A, &head(&u64::MAX.to_string())), (B, "")]);
    let relay = relay::start(vec![relay::Canned::json(200, &answer)]).await;
    let mut t = dial(&relay);
    let heads = t.relay_heads(&[A, B]).await.expect("an answer");
    assert_eq!(heads[&A], [(DEVICE, u64::MAX)].into());
    assert!(heads[&B].is_empty());
    let seen = relay.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/api/v1/sync/heads");
}

/// An answer that says nothing of a stream is refused. Read as "holds nothing",
/// it would have the device send all of that stream's ops again.
#[tokio::test]
async fn a_stream_left_out_is_not_an_empty_one() {
    for answer in [
        heads_of(&[(A, "")]),
        heads_of(&[(A, ""), (B, &head("-1"))]),
        heads_of(&[(A, ""), (B, &head("1").replace("0d", "zz"))]),
        "{}".to_owned(),
    ] {
        let relay = relay::start(vec![relay::Canned::json(200, &answer)]).await;
        let err = dial(&relay).relay_heads(&[A, B]).await.unwrap_err();
        assert!(
            matches!(err, TransportError::Protocol(_)),
            "{answer}: {err}"
        );
    }
}

/// A relay from before the route says 404, which is not a refusal of the
/// session. Any other refusal is one, with the relay's code.
#[tokio::test]
async fn a_relay_without_the_route_is_told_from_one_that_refuses() {
    let relay = relay::start(vec![
        relay::Canned::json(404, r#"{"code":"NOT_FOUND"}"#),
        relay::Canned::json(503, r#"{"code":"RELAY_STORAGE_UNAVAILABLE"}"#),
    ])
    .await;
    let mut t = dial(&relay);
    let err = t.relay_heads(&[A]).await.unwrap_err();
    assert!(matches!(err, TransportError::Unsupported), "{err}");
    let err = t.relay_heads(&[A]).await.unwrap_err();
    assert_eq!(code_of(&err), "RELAY_STORAGE_UNAVAILABLE");
}

/// More streams than one request may name go in several, and none is lost.
#[tokio::test]
async fn many_streams_are_asked_in_several_requests() {
    let ids: Vec<[u8; 16]> = (0..513_u16)
        .map(|n| {
            let mut id = [0; 16];
            id[..2].copy_from_slice(&n.to_be_bytes());
            id
        })
        .collect();
    let answer = |ids: &[[u8; 16]]| {
        let all: Vec<_> = ids.iter().map(|id| (*id, "")).collect();
        relay::Canned::json(200, &heads_of(&all))
    };
    let relay = relay::start(vec![answer(&ids[..512]), answer(&ids[512..])]).await;
    let heads = dial(&relay).relay_heads(&ids).await.expect("answers");
    assert_eq!(heads.len(), 513);
    assert_eq!(relay.seen().len(), 2);
}
