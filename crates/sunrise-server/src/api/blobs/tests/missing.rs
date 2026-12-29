//! Which blobs a relay says it lacks (ADR-0086 §7).

use super::*;
async fn missing(client: &Client, bearer: &str, ids: &[String]) -> Res {
    client
        .send_as(
            Method::POST,
            "/api/v1/blobs/missing",
            Some(bearer),
            Some(&serde_json::json!({ "blob_ids": ids })),
        )
        .await
}

/// The blobs that are not there, in the order asked, and one of another account
/// among them.
#[tokio::test]
async fn the_blobs_the_relay_lacks_are_named() {
    let (client, _guard) = Client::with_blob_root_and_verifier();
    let held = upload(&client, &CHUNKS).await;
    let gone = format!("blb_{}", "0".repeat(32));
    let ids = [gone.clone(), held.clone()];
    let res = missing(&client, BEARER, &ids).await;
    res.assert_status(StatusCode::OK);
    assert_eq!(res.json()["missing"], serde_json::json!([gone]));
    let res = missing(&client, SECOND_BEARER, &ids).await;
    assert_eq!(res.json()["missing"], serde_json::json!(ids));
}

#[tokio::test]
async fn a_question_that_is_too_long_or_names_no_blob_is_refused() {
    let (client, _guard) = Client::with_blob_root();
    let id = format!("blb_{}", "0".repeat(32));
    for ids in [vec![id; 129], vec!["nonsense".to_owned()]] {
        let res = missing(&client, BEARER, &ids).await;
        res.assert_status(StatusCode::BAD_REQUEST);
    }
}
