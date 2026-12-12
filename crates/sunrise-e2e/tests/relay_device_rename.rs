//! A device's relay label follows its rename (#1401), through the seam the
//! Swift app drives.
//!
//! A device registers under the name its cert carries, and
//! `Command::RenameDevice` re-issues the cert under a new one; until
//! `PUT /api/v1/devices/me/nickname` existed the relay kept the old label.
//! This runs against a relay that **requires** the device binding, because the
//! route renames whichever device signed: a test against the self-host
//! verifier would pass with no signature at all.

#![allow(clippy::missing_panics_doc, clippy::doc_markdown)]

use std::sync::Arc;
use std::time::Duration;

use sunrise_core_bindings::SunriseCore;
use sunrise_e2e::spawn_relay_with;
use sunrise_server::{MetadataStore, ServerConfig, StaticVerifier, Subject};

const ISSUER: &str = "https://idp.example";
const BEARER: &str = "alice-token";

/// A relay that demands a device binding, and a handle on its store.
async fn bound_relay() -> (String, tokio::task::JoinHandle<()>, Arc<dyn MetadataStore>) {
    let config = ServerConfig {
        oidc_issuer: Some(ISSUER.to_owned()),
        oidc_client_id: Some("sunrise".to_owned()),
        ..ServerConfig::default()
    };
    assert!(config.device_sig_required());
    let mut captured: Option<Arc<dyn MetadataStore>> = None;
    let (addr, handle) = spawn_relay_with(config, |state| {
        captured = Some(state.store.clone());
        state.with_verifier(Arc::new(
            StaticVerifier::default().with(BEARER, Subject::new(ISSUER, "alice")),
        ))
    })
    .await;
    (
        format!("http://{addr}"),
        handle,
        captured.expect("the harness hands back the relay's own store"),
    )
}

/// The relay's label for `relay_device_id` on alice's account.
async fn relay_label(store: &Arc<dyn MetadataStore>, relay_device_id: &str) -> String {
    let account = store
        .resolve_account(&Subject::new(ISSUER, "alice"), false, 0)
        .await
        .expect("alice has an account");
    store
        .list_devices(&account.account_id)
        .await
        .expect("read devices")
        .into_iter()
        .find(|d| d.device_id == relay_device_id)
        .expect("the device is registered")
        .nickname
}

async fn founding_device(url: &str, dir: &std::path::Path, root: u8) -> (Arc<SunriseCore>, String) {
    let device = SunriseCore::open_named(
        dir.to_string_lossy().into_owned(),
        vec![root; 32],
        "0.1.0+e2e".into(),
        None,
        Some("phone".into()),
    )
    .await
    .expect("the vault opens");
    let relay_device_id = device
        .bootstrap_account(
            url.to_owned(),
            BEARER.into(),
            "alice@example.com".into(),
            device.device_nickname(),
            1,
        )
        .await
        .expect("the device registers")
        .device_id;
    (device, relay_device_id)
}

/// Renamed in the vault, the relay keeps the old label until it is told;
/// told, it holds the cert's name.
#[tokio::test(flavor = "multi_thread")]
async fn the_relay_label_follows_a_rename_when_told() {
    let (url, relay, store) = bound_relay().await;
    let dir = tempfile::tempdir().expect("vault dir");
    let (device, relay_device_id) = founding_device(&url, dir.path(), 0x74).await;
    assert_eq!(relay_label(&store, &relay_device_id).await, "phone");

    // No session was started, so nothing names a relay to tell.
    device
        .rename_device("Desk Phone".into())
        .await
        .expect("the vault renames");
    assert_eq!(relay_label(&store, &relay_device_id).await, "phone");

    device
        .rename_relay_device(url.clone(), BEARER.into(), relay_device_id.clone())
        .await
        .expect("the relay renames the signing device");
    assert_eq!(relay_label(&store, &relay_device_id).await, "Desk Phone");

    device.shutdown().await;
    relay.abort();
}

/// A rename made with no session reaches the relay when the next session
/// starts, without the caller asking.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_start_carries_an_offline_rename_to_the_relay() {
    let (url, relay, store) = bound_relay().await;
    let dir = tempfile::tempdir().expect("vault dir");
    let (device, relay_device_id) = founding_device(&url, dir.path(), 0x75).await;

    device
        .rename_device("Travel Phone".into())
        .await
        .expect("the vault renames");
    device
        .start_sync(
            url.clone(),
            Some(BEARER.into()),
            Some(relay_device_id.clone()),
        )
        .expect("the session starts");

    // The announcement runs in the background; give it a bounded while.
    let mut label = relay_label(&store, &relay_device_id).await;
    for _ in 0..200 {
        if label == "Travel Phone" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        label = relay_label(&store, &relay_device_id).await;
    }
    assert_eq!(label, "Travel Phone");

    device.shutdown().await;
    relay.abort();
}

/// Renames made in quick succession during a session leave the relay holding
/// the last name: the background sends take turns, each reading the name
/// when its turn comes, so none can land an older name after a newer one.
#[tokio::test(flavor = "multi_thread")]
async fn quick_renames_leave_the_relay_holding_the_last_name() {
    let (url, relay, store) = bound_relay().await;
    let dir = tempfile::tempdir().expect("vault dir");
    let (device, relay_device_id) = founding_device(&url, dir.path(), 0x76).await;
    device
        .start_sync(
            url.clone(),
            Some(BEARER.into()),
            Some(relay_device_id.clone()),
        )
        .expect("the session starts");

    for name in ["First Phone", "Second Phone", "Third Phone"] {
        device
            .rename_device(name.into())
            .await
            .expect("the vault renames");
    }
    // The explicit send waits its turn behind every background send already
    // queued, and reads the name when it runs.
    device
        .rename_relay_device(url.clone(), BEARER.into(), relay_device_id.clone())
        .await
        .expect("the relay renames the signing device");

    // Any background send still to run reads the same last name; give them a
    // bounded while and check the label never moves off it.
    for _ in 0..20 {
        assert_eq!(relay_label(&store, &relay_device_id).await, "Third Phone");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    device.shutdown().await;
    relay.abort();
}
