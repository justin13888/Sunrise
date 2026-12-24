//! A vault known without its key: the card an open writes, and setting a
//! vault aside, putting it back and deleting it, under the vault's lock.

use std::path::{Path, PathBuf};

use sunrise_core::{Core, CoreConfig, CoreError, Unlock};
use sunrise_crypto::keys::VaultRootKey;

fn cfg(dir: &Path) -> CoreConfig {
    let mut cfg =
        CoreConfig::production(dir.to_path_buf(), "9.9.9").with_build_commit("commit-under-test");
    cfg.device_nickname = Some("Desk".into());
    cfg
}

async fn open(dir: &Path, root: u8) -> Result<Core, CoreError> {
    Core::open(
        cfg(dir),
        Unlock::DevicePaired {
            root: VaultRootKey::from_bytes([root; 32]),
            paired: None,
        },
    )
    .await
}

/// A closed vault at `<tmp>/vault`.
async fn closed_vault(root: u8) -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("vault");
    open(&dir, root).await.unwrap().close().await.unwrap();
    (tmp, dir)
}

#[tokio::test]
async fn an_open_writes_a_card_that_says_which_vault_and_nothing_in_it() {
    let (_tmp, dir) = closed_vault(7).await;
    let facts = Core::vault_facts(&dir);
    let card = facts.card.expect("the open wrote a card");
    assert_eq!(card.app_version, "9.9.9");
    assert_eq!(card.build_commit, "commit-under-test");
    assert_eq!(card.device_name.as_deref(), Some("Desk"));
    assert!(card.created_at.is_some(), "this open made the vault");
    // Exactly these fields: adding one that says what is in the vault should
    // have to change this line.
    let json: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(&std::fs::read(dir.join("vault.json")).unwrap()).unwrap();
    let mut keys: Vec<&str> = json.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "app_version",
            "build_commit",
            "created_at",
            "device_name",
            "last_opened_at",
            "storage_v",
            "v",
            "vault_id"
        ]
    );
}

#[tokio::test]
async fn a_card_that_cannot_be_written_does_not_fail_the_open() {
    let (_tmp, dir) = closed_vault(7).await;
    let card = dir.join("vault.json");
    std::fs::remove_file(&card).unwrap();
    // A directory in the card's place: the rename onto it fails.
    std::fs::create_dir_all(card.join("x")).unwrap();
    let core = open(&dir, 7).await.expect("the vault still opens");
    core.close().await.unwrap();
    assert!(Core::vault_facts(&dir).fingerprint.is_some());
}

/// Reset, a new vault, then the old one back: each opens under its own root,
/// and both are still there.
#[tokio::test]
async fn a_vault_set_aside_comes_back_and_the_one_it_displaces_is_kept() {
    let (_tmp, dir) = closed_vault(7).await;
    let old = Core::vault_facts(&dir).fingerprint;
    let aside = Core::set_vault_aside(&cfg(&dir)).unwrap();
    assert!(!dir.exists());
    let listed = Core::set_aside_vaults(&dir);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].facts.path, aside);
    assert_eq!(listed[0].facts.fingerprint, old);

    open(&dir, 8).await.unwrap().close().await.unwrap();
    let new = Core::vault_facts(&dir).fingerprint;
    assert_ne!(new, old);

    let displaced = Core::restore_set_aside(&cfg(&dir), &aside)
        .unwrap()
        .unwrap();
    assert_eq!(Core::vault_facts(&dir).fingerprint, old);
    assert_eq!(Core::vault_facts(&displaced).fingerprint, new);
    open(&dir, 7).await.unwrap().close().await.unwrap();
    open(&displaced, 8).await.unwrap().close().await.unwrap();
}

#[tokio::test]
async fn an_open_vault_is_neither_moved_nor_deleted() {
    let (_tmp, dir) = closed_vault(7).await;
    let live = open(&dir, 7).await.unwrap();
    assert!(matches!(
        Core::set_vault_aside(&cfg(&dir)),
        Err(CoreError::VaultLock(_))
    ));
    live.close().await.unwrap();

    let aside = Core::set_vault_aside(&cfg(&dir)).unwrap();
    let held = open(&aside, 7).await.unwrap();
    assert!(matches!(
        Core::delete_set_aside(&cfg(&dir), &aside),
        Err(CoreError::VaultLock(_))
    ));
    assert!(matches!(
        Core::restore_set_aside(&cfg(&dir), &aside),
        Err(CoreError::VaultLock(_))
    ));
    held.close().await.unwrap();
    assert!(aside.exists());

    Core::delete_set_aside(&cfg(&dir), &aside).unwrap();
    assert!(!aside.exists());
    assert!(Core::set_aside_vaults(&dir).is_empty());
}
