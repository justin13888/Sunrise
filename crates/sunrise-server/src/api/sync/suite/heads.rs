//! What the relay says its log holds: how a device tells that one restored
//! from a backup has lost ops (ADR-0086).

use super::*;
use crate::api::sync::MAX_HEAD_STREAMS;
use crate::api::testing::Res;

async fn heads_as(client: &Client, bearer: &str, id: &str, streams: &[String]) -> Res {
    client
        .send_with(
            Method::POST,
            "/api/v1/sync/heads",
            Some(bearer),
            Some(&serde_json::json!({ "streams": streams })),
            &[("x-sunrise-session", id)],
        )
        .await
}

/// The heads of [`STREAM_BYTES`], as `(device, seq)`.
async fn heads(client: &Client, bearer: &str, id: &str) -> Vec<(String, u64)> {
    let res = heads_as(client, bearer, id, &[stream_hex()]).await;
    res.assert_status(StatusCode::OK);
    let body = res.json();
    let [stream] = body["streams"].as_array().expect("streams").as_slice() else {
        panic!("one stream asked, one answered: {body}")
    };
    assert_eq!(stream["stream_id"], stream_hex());
    let heads = stream["heads"].as_array().expect("heads");
    heads
        .iter()
        .map(|h| {
            let device = h["device_id"].as_str().expect("a device").to_owned();
            (device, h["seq"].as_u64().expect("a seq"))
        })
        .collect()
}

/// The highest `seq` of each device, over every batch, and nothing for a
/// stream that never held an op or for another account's.
#[tokio::test]
async fn the_highest_op_of_each_device_is_stated() {
    let verifier = StaticVerifier::default()
        .with("alice", Subject::new(ISSUER, "alice"))
        .with("bob", Subject::new(ISSUER, "bob"));
    let state = ServerState::new(ServerConfig::default()).with_verifier(Arc::new(verifier));
    let client = Client::from_state(state);
    let (alice, bob) = ("Bearer alice", "Bearer bob");
    let id = session_as(&client, alice).await;
    assert_eq!(heads(&client, alice, &id).await, []);

    let (one, two) = ([1u8; 16], [2u8; 16]);
    let ops = vec![envelope(two, 1), envelope(two, 2), envelope(one, 9)];
    publish_as(&client, alice, &id, ops, 1).await;
    publish_as(&client, alice, &id, vec![envelope(two, 7)], 2).await;
    publish_as(&client, alice, &id, vec![envelope(one, 4)], 3).await;
    assert_eq!(
        heads(&client, alice, &id).await,
        [(hex::encode(one), 9), (hex::encode(two), 7)]
    );

    let other = session_as(&client, bob).await;
    assert_eq!(heads(&client, bob, &other).await, []);
}

/// Retention is not loss: an evicted op was here, so its device sends nothing
/// again for it.
#[tokio::test]
async fn an_evicted_op_still_counts() {
    let caps = DurableCaps {
        max_bytes: 1,
        ..DurableCaps::default()
    };
    let state = ServerState::new(ServerConfig::default()).with_durable_caps(caps);
    let client = Client::from_state(state);
    let id = establish(&client).await;
    let (gone, kept) = ([1u8; 16], [2u8; 16]);
    publish(&client, &id, vec![envelope(gone, 5)], 1).await;
    publish(&client, &id, vec![envelope(kept, 1)], 2).await;
    assert_eq!(
        heads(&client, BEARER, &id).await,
        [(hex::encode(gone), 5), (hex::encode(kept), 1)]
    );
}

/// Each stream costs a read, so a request names a bounded number of them, and
/// one that is not an id is refused.
#[tokio::test]
async fn a_request_names_a_bounded_number_of_streams() {
    let client = Client::new(ServerConfig::default());
    let id = establish(&client).await;
    let ask = |n: usize| vec![stream_hex(); n];
    for (streams, status) in [
        (ask(MAX_HEAD_STREAMS), StatusCode::OK),
        (ask(MAX_HEAD_STREAMS + 1), StatusCode::BAD_REQUEST),
        (vec!["not an id".to_owned()], StatusCode::BAD_REQUEST),
    ] {
        heads_as(&client, BEARER, &id, &streams)
            .await
            .assert_status(status);
    }
}
