//! A device's name: what the client hands a vault it creates, and
//! `Command::RenameDevice` re-issuing this device's own cert (#1383).

use super::*;
use crate::keychain::{fit_nickname, DEFAULT_DEVICE_NICKNAME};
use crate::queries::{Query, QueryResult};
use sunrise_crypto::{DeviceCert, MAX_NICKNAME_BYTES};

/// A config for `dir` that names the device it creates `name`.
fn named(dir: &std::path::Path, name: Option<&str>) -> CoreConfig {
    CoreConfig {
        device_nickname: name.map(str::to_owned),
        ..cfg(dir)
    }
}

/// The name `core`'s device list gives device `id`.
async fn listed_name(core: &Core, id: [u8; 16]) -> Option<String> {
    let QueryResult::Devices(rows) = core.query(Query::DeviceList).await.unwrap() else {
        panic!("DeviceList answers with devices");
    };
    rows.into_iter()
        .find(|r| r.device_id == id)
        .map(|r| r.nickname)
}

/// `from`'s own envelopes delivered to `to`: its device certs first, in the
/// order it published them, since every other op is verified under one.
pub(super) async fn deliver(from: &Core, to: &Core) {
    let me = from.device_id();
    let mut envelopes: Vec<(String, Vec<u8>)> = {
        let db = from.db.lock();
        let mut stmt = db
            .conn()
            .prepare("SELECT inner_kind, envelope FROM ops WHERE device_id = ? ORDER BY seq")
            .unwrap();
        stmt.query_map(rusqlite::params![&me[..]], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    };
    envelopes.sort_by_key(|(kind, _)| kind != "device.cert");
    for (_, env) in envelopes {
        to.apply_remote(&env).await.unwrap();
    }
}

#[test]
fn a_derived_name_is_fitted_rather_than_refused() {
    assert_eq!(fit_nickname(None), DEFAULT_DEVICE_NICKNAME);
    assert_eq!(fit_nickname(Some("   ")), DEFAULT_DEVICE_NICKNAME);
    assert_eq!(fit_nickname(Some("  Studio Mac \n")), "Studio Mac");
    // 40 two-byte characters: 80 bytes, cut at a character boundary.
    let long = "é".repeat(40);
    let fitted = fit_nickname(Some(&long));
    assert!(fitted.len() <= MAX_NICKNAME_BYTES);
    assert_eq!(fitted, "é".repeat(MAX_NICKNAME_BYTES / 2));
}

#[tokio::test]
async fn a_founding_vault_carries_the_name_its_client_gave() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(named(dir.path(), Some(" Studio Mac ")), unlock())
        .await
        .unwrap();
    assert_eq!(core.device_nickname(), "Studio Mac");
    let cert = DeviceCert::from_cbor(&core.device_cert()).unwrap();
    assert_eq!(cert.body.nickname, "Studio Mac", "the cert carries it");
    assert_eq!(
        listed_name(&core, core.device_id()).await.as_deref(),
        Some("Studio Mac"),
        "and so does the device list"
    );
    core.close().await.unwrap();

    // An existing vault keeps its name whatever the next open passes.
    let core = Core::open(named(dir.path(), Some("Other")), unlock())
        .await
        .unwrap();
    assert_eq!(core.device_nickname(), "Studio Mac");
    core.close().await.unwrap();
}

#[tokio::test]
async fn a_vault_opened_with_no_name_takes_the_placeholder() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(cfg(dir.path()), unlock()).await.unwrap();
    assert_eq!(core.device_nickname(), DEFAULT_DEVICE_NICKNAME);
    core.close().await.unwrap();
}

#[tokio::test]
async fn a_rename_reissues_the_cert_and_reaches_a_sibling() {
    let owner_dir = tempfile::tempdir().unwrap();
    let owner = Core::open(named(owner_dir.path(), Some("Old name")), unlock())
        .await
        .unwrap();
    let payload = owner
        .pair_device_in_process("Phone".into(), "ios".into(), [0x71; 32], [0x72; 32])
        .unwrap();
    let sibling_dir = tempfile::tempdir().unwrap();
    let sibling = Core::open(
        cfg(sibling_dir.path()),
        Unlock::DevicePaired {
            root: VaultRootKey::from_bytes([2u8; 32]),
            paired: Some(Box::new(payload)),
        },
    )
    .await
    .unwrap();

    let before = DeviceCert::from_cbor(&owner.device_cert()).unwrap();
    let done = owner
        .submit(Command::RenameDevice {
            nickname: "  New name ".into(),
        })
        .await
        .unwrap();
    assert_eq!(done.entity.bytes(), &owner.device_id());

    let after = DeviceCert::from_cbor(&owner.device_cert()).unwrap();
    assert_eq!(after.body.nickname, "New name");
    assert_eq!(after.body.d_s_pub, before.body.d_s_pub, "same keys");
    assert_eq!(after.body.d_d_pub, before.body.d_d_pub, "same keys");
    assert_eq!(after.body.platform, before.body.platform);
    after
        .verify_binding(&owner.identity_signing_pub(), &owner.identity_id())
        .expect("signed by the account identity");
    assert_eq!(owner.device_nickname(), "New name");
    assert_eq!(
        listed_name(&owner, owner.device_id()).await.as_deref(),
        Some("New name")
    );

    deliver(&owner, &sibling).await;
    assert_eq!(
        listed_name(&sibling, owner.device_id()).await.as_deref(),
        Some("New name"),
        "the sibling's device list takes the name from the published cert"
    );

    // The name survives a reopen: it is the cert `local_identity` holds.
    owner.close().await.unwrap();
    let owner = Core::open(named(owner_dir.path(), Some("Old name")), unlock())
        .await
        .unwrap();
    assert_eq!(owner.device_nickname(), "New name");
    owner.close().await.unwrap();
    sibling.close().await.unwrap();
}

#[tokio::test]
async fn a_paired_device_cannot_rename_itself() {
    let owner_dir = tempfile::tempdir().unwrap();
    let owner = Core::open(cfg(owner_dir.path()), unlock()).await.unwrap();
    let payload = owner
        .pair_device_in_process("Phone".into(), "ios".into(), [0x71; 32], [0x72; 32])
        .unwrap();
    let sibling_dir = tempfile::tempdir().unwrap();
    let sibling = Core::open(
        cfg(sibling_dir.path()),
        Unlock::DevicePaired {
            root: VaultRootKey::from_bytes([2u8; 32]),
            paired: Some(Box::new(payload)),
        },
    )
    .await
    .unwrap();
    let ops_before = sibling
        .db
        .lock()
        .conn()
        .query_row("SELECT count(*) FROM ops", [], |r| r.get::<_, i64>(0));

    assert!(sibling
        .submit(Command::RenameDevice {
            nickname: "Mine now".into(),
        })
        .await
        .is_err());
    assert_eq!(sibling.device_nickname(), "Phone");
    let ops_after = sibling
        .db
        .lock()
        .conn()
        .query_row("SELECT count(*) FROM ops", [], |r| r.get::<_, i64>(0));
    assert_eq!(
        ops_before.unwrap(),
        ops_after.unwrap(),
        "nothing was written"
    );
    owner.close().await.unwrap();
    sibling.close().await.unwrap();
}

#[tokio::test]
async fn a_name_a_cert_cannot_carry_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(named(dir.path(), Some("Kept")), unlock())
        .await
        .unwrap();
    for bad in ["", "   ", &"x".repeat(MAX_NICKNAME_BYTES + 1)] {
        assert!(
            core.submit(Command::RenameDevice {
                nickname: bad.to_string(),
            })
            .await
            .is_err(),
            "{bad:?} is refused"
        );
    }
    assert_eq!(core.device_nickname(), "Kept");
    core.close().await.unwrap();
}
