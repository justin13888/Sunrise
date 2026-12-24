//! Which vault this is, across the seam, with no key and nothing open: what
//! its identity card and files say, and the vaults set aside beside it.
//!
//! [`crate::vault_repair::set_vault_aside`] is what sets one aside. A client
//! keeps the root it was written under; these calls move and delete
//! directories, and never see a key.

use std::path::PathBuf;

use sunrise_core::{Core, SetAsideVault, VaultFacts};

use crate::vault_repair::{files_cfg, open_failed};
use crate::BindingError;

/// What can be said about a vault without its key; see
/// [`sunrise_core::VaultFacts`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct VaultFactsItem {
    /// The vault directory.
    pub path: String,
    /// `A1B2-C3D4`: what a person compares.
    pub fingerprint: Option<String>,
    /// When it was made, Unix ms.
    pub created_at_ms: Option<i64>,
    /// When it was last opened, Unix ms.
    pub last_opened_at_ms: Option<i64>,
    /// The size of the vault file, in bytes.
    pub size_bytes: u64,
    /// How many snapshots it keeps.
    pub snapshot_count: u32,
    /// When the newest was taken, Unix ms.
    pub last_snapshot_at_ms: Option<i64>,
    /// The version of the app that last opened it; `None` without a card.
    pub app_version: Option<String>,
    /// The commit of the build that last opened it; `None` without a card.
    pub build_commit: Option<String>,
    /// The device it is on; `None` without a card.
    pub device_name: Option<String>,
}

fn ms(v: Option<u64>) -> Option<i64> {
    v.and_then(|v| i64::try_from(v).ok())
}

impl From<VaultFacts> for VaultFactsItem {
    fn from(f: VaultFacts) -> Self {
        let (app_version, build_commit, device_name) = f.card.map_or((None, None, None), |c| {
            (Some(c.app_version), Some(c.build_commit), c.device_name)
        });
        Self {
            path: f.path.to_string_lossy().into_owned(),
            fingerprint: f.fingerprint,
            created_at_ms: ms(f.created_at_ms),
            last_opened_at_ms: ms(f.last_opened_at_ms),
            size_bytes: f.size_bytes,
            snapshot_count: f.n_snapshots,
            last_snapshot_at_ms: ms(f.last_snapshot_at_ms),
            app_version: app_version.filter(|v| !v.is_empty()),
            build_commit: build_commit.filter(|v| !v.is_empty()),
            device_name,
        }
    }
}

/// One vault moved aside.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SetAsideVaultItem {
    /// What its files say about it.
    pub facts: VaultFactsItem,
    /// What a person types to delete it for good
    /// ([`sunrise_core::SetAsideVault::confirm_phrase`]).
    pub confirm_phrase: String,
}

impl From<SetAsideVault> for SetAsideVaultItem {
    fn from(v: SetAsideVault) -> Self {
        Self {
            confirm_phrase: v.confirm_phrase(),
            facts: v.facts.into(),
        }
    }
}

/// What can be said about the vault in `vault_dir` without its key; see
/// [`sunrise_core::Core::vault_facts`].
#[uniffi::export]
#[must_use]
pub fn vault_facts(vault_dir: String) -> VaultFactsItem {
    Core::vault_facts(&PathBuf::from(vault_dir)).into()
}

/// The vaults set aside beside the one in `vault_dir`, the latest first; see
/// [`sunrise_core::Core::set_aside_vaults`].
#[uniffi::export]
#[must_use]
pub fn set_aside_vaults(vault_dir: String) -> Vec<SetAsideVaultItem> {
    Core::set_aside_vaults(&PathBuf::from(vault_dir))
        .into_iter()
        .map(Into::into)
        .collect()
}

/// Put the vault set aside at `aside` back in `vault_dir`, and return where
/// the vault it displaced was set aside; see
/// [`sunrise_core::Core::restore_set_aside`].
///
/// # Errors
///
/// [`BindingError::VaultBusy`] while either vault is open;
/// [`BindingError::Core`] for a path that is not one of the vault's
/// set-aside ones, or a move that failed.
#[uniffi::export]
pub fn restore_set_aside_vault(
    vault_dir: String,
    aside: String,
) -> Result<Option<String>, BindingError> {
    let displaced = Core::restore_set_aside(&files_cfg(vault_dir), &PathBuf::from(aside))
        .map_err(open_failed)?;
    Ok(displaced.map(|p| p.to_string_lossy().into_owned()))
}

/// Whether `typed` is what deletes the vault set aside at `aside`: its
/// [`SetAsideVaultItem::confirm_phrase`], whatever its case and the space
/// around it.
#[uniffi::export]
#[must_use]
pub fn set_aside_delete_confirmed(vault_dir: String, aside: String, typed: String) -> bool {
    let aside = PathBuf::from(aside);
    Core::set_aside_vaults(&PathBuf::from(vault_dir))
        .iter()
        .any(|v| v.facts.path == aside && v.confirmed_by(&typed))
}

/// Delete the vault set aside at `aside` for good, given the phrase the user
/// typed; see [`sunrise_core::Core::delete_set_aside`]. The client then
/// deletes the root it kept for it.
///
/// # Errors
///
/// [`BindingError::Core`] when `typed` is not that vault's
/// [`SetAsideVaultItem::confirm_phrase`], for a path that is not one of the
/// vault's set-aside ones, or a delete that failed;
/// [`BindingError::VaultBusy`] while that vault is open.
#[uniffi::export]
pub fn delete_set_aside_vault(
    vault_dir: String,
    aside: String,
    typed: String,
) -> Result<(), BindingError> {
    if !set_aside_delete_confirmed(vault_dir.clone(), aside.clone(), typed) {
        return Err(BindingError::Core(
            "the text typed does not name a vault set aside here".to_owned(),
        ));
    }
    Core::delete_set_aside(&files_cfg(vault_dir), &PathBuf::from(aside)).map_err(open_failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vault_is_deleted_only_when_its_own_phrase_was_typed() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().join("vault").to_string_lossy().into_owned();
        let aside = tmp.path().join("vault.set-aside-1");
        std::fs::create_dir(&aside).unwrap();
        std::fs::write(aside.join("vault.db"), [1u8; 64]).unwrap();

        let listed = set_aside_vaults(vault.clone());
        assert_eq!(listed.len(), 1);
        let (path, phrase) = (
            listed[0].facts.path.clone(),
            listed[0].confirm_phrase.clone(),
        );
        for wrong in ["", "vault", "delete"] {
            delete_set_aside_vault(vault.clone(), path.clone(), wrong.into()).unwrap_err();
        }
        assert!(aside.exists());
        delete_set_aside_vault(vault.clone(), path, phrase).unwrap();
        assert!(!aside.exists());
        assert!(set_aside_vaults(vault).is_empty());
    }
}
