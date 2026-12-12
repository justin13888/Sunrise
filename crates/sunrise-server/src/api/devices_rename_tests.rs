//! `PUT /api/v1/devices/me/nickname` through the real router.
//!
//! Issue #1401: after `Command::RenameDevice` the relay kept the label the
//! device registered under.

use crate::api::error::codes;
use crate::api::testing::{code_of, register_device, send_signed, Client};
use crate::ServerConfig;
use kynos::http::{Method, StatusCode};

const RENAME: &str = "/api/v1/devices/me/nickname";

/// A vault id, Crockford base-32 of 16 bytes, the way a `device_revoke`
/// names one.
const PHONE_VAULT_ID: &str = "01J8ZQ7X9K3M5N7P9R1T3V5W7Y";
/// A second one, for the laptop doing the revoking.
const LAPTOP_VAULT_ID: &str = "01J8ZQ7X9K3M5N7P9R1T3V5W80";

/// The nickname of each row on the account, by relay id.
async fn nicknames(client: &Client) -> std::collections::HashMap<String, String> {
    let res = client.send(Method::GET, "/api/v1/devices", None).await;
    res.assert_status(StatusCode::OK);
    res.json()
        .as_array()
        .expect("a list")
        .iter()
        .map(|d| {
            (
                d["device_id"].as_str().unwrap().to_owned(),
                d["nickname"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

/// A signed rename reaches every row the signing device registered, leaves
/// another device alone, and is counted.
#[tokio::test]
async fn a_device_renames_every_row_it_registered_and_no_other() {
    let client = Client::new(ServerConfig::default());
    let (first, key) = register_device(&client, 40, "phone", Some(PHONE_VAULT_ID)).await;
    let (second, _) = register_device(&client, 40, "phone", Some(PHONE_VAULT_ID)).await;
    let (laptop, _) = register_device(&client, 41, "laptop", Some(LAPTOP_VAULT_ID)).await;

    send_signed(
        &client,
        "PUT",
        RENAME,
        &first,
        &key,
        Some(&serde_json::json!({ "nickname": "Desk Phone" })),
    )
    .await
    .assert_status(StatusCode::NO_CONTENT);

    let names = nicknames(&client).await;
    assert_eq!(names[&first], "Desk Phone");
    assert_eq!(
        names[&second], "Desk Phone",
        "a second row is the same device"
    );
    assert_eq!(names[&laptop], "laptop");
    assert_eq!(client.metrics.get("sunrise_devices_rename_total"), 1);

    // The same name again is a success, so a client can send it whenever it
    // is unsure the relay heard.
    send_signed(
        &client,
        "PUT",
        RENAME,
        &second,
        &key,
        Some(&serde_json::json!({ "nickname": "Desk Phone" })),
    )
    .await
    .assert_status(StatusCode::NO_CONTENT);
}

/// The bound is registration's, at the byte the constant names, and a blank
/// name is refused; neither writes.
#[tokio::test]
async fn a_rename_is_held_to_the_registration_bound() {
    let client = Client::new(ServerConfig::default());
    let (id, key) = register_device(&client, 42, "phone", None).await;

    for refused in ["   ".to_owned(), "n".repeat(super::MAX_NICKNAME_BYTES + 1)] {
        let res = send_signed(
            &client,
            "PUT",
            RENAME,
            &id,
            &key,
            Some(&serde_json::json!({ "nickname": refused })),
        )
        .await;
        res.assert_status(StatusCode::BAD_REQUEST);
        assert_eq!(code_of(&res), codes::VALIDATION_INVALID);
    }
    assert_eq!(nicknames(&client).await[&id], "phone");

    let at_bound = "n".repeat(super::MAX_NICKNAME_BYTES);
    send_signed(
        &client,
        "PUT",
        RENAME,
        &id,
        &key,
        Some(&serde_json::json!({ "nickname": at_bound })),
    )
    .await
    .assert_status(StatusCode::NO_CONTENT);
    assert_eq!(nicknames(&client).await[&id], at_bound);
}

/// An unsigned rename names no device, so it renames none.
#[tokio::test]
async fn an_unsigned_rename_is_refused() {
    let client = Client::new(ServerConfig::default());
    let (id, _) = register_device(&client, 43, "phone", None).await;

    let res = client
        .send(
            Method::PUT,
            RENAME,
            Some(&serde_json::json!({ "nickname": "Stolen" })),
        )
        .await;
    res.assert_status(StatusCode::FORBIDDEN);
    assert_eq!(code_of(&res), codes::AUTH_DEVICE_NOT_OWNER);
    assert_eq!(nicknames(&client).await[&id], "phone");
}

/// A revoked device cannot sign at all, so it cannot rename the row its
/// revoker left behind.
#[tokio::test]
async fn a_revoked_device_cannot_rename_itself() {
    let client = Client::new(ServerConfig::default());
    let (phone, phone_key) = register_device(&client, 44, "phone", Some(PHONE_VAULT_ID)).await;
    let (laptop, laptop_key) = register_device(&client, 45, "laptop", Some(LAPTOP_VAULT_ID)).await;
    send_signed(
        &client,
        "DELETE",
        &format!("/api/v1/devices/by-vault-id/{PHONE_VAULT_ID}"),
        &laptop,
        &laptop_key,
        None,
    )
    .await
    .assert_status(StatusCode::NO_CONTENT);

    send_signed(
        &client,
        "PUT",
        RENAME,
        &phone,
        &phone_key,
        Some(&serde_json::json!({ "nickname": "Still Here" })),
    )
    .await
    .assert_status(StatusCode::UNAUTHORIZED);
    assert_eq!(nicknames(&client).await[&phone], "phone");
}
