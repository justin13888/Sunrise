//! Vault snapshots across the seam (`docs/04-storage/snapshots.md`): list,
//! take, verify, restore, and open one as a read-only [`SunriseCore`].
//!
//! [`vault_snapshots`] and [`restore_vault_snapshot`] run with the vault
//! closed, as [`crate::vault_repair`]'s calls do; the rest run on an open
//! core, whose key reads the snapshot.

use std::path::PathBuf;
use std::sync::Arc;

use sunrise_core::{Core, CoreConfig, Snapshot, SnapshotKind, Unlock};
use sunrise_crypto::keys::VaultRootKey;

use crate::vault_repair::open_failed;
use crate::{vault_root_bytes, BindingError, SunriseCore};

/// Why a snapshot was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum VaultSnapshotKind {
    /// The automatic one, at most once a day.
    Daily,
    /// One the user asked for; never pruned.
    Manual,
    /// Taken before the vault was migrated.
    PreMigration,
}

impl From<SnapshotKind> for VaultSnapshotKind {
    fn from(k: SnapshotKind) -> Self {
        match k {
            SnapshotKind::Daily => Self::Daily,
            SnapshotKind::Manual => Self::Manual,
            SnapshotKind::PreMigration => Self::PreMigration,
        }
    }
}

/// One snapshot of the vault.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct VaultSnapshotItem {
    /// `<UTC time>-v<storage_v>-<kind>`: what the other calls take.
    pub id: String,
    /// Why it was taken.
    pub kind: VaultSnapshotKind,
    /// When, Unix milliseconds.
    pub created_at_ms: i64,
    /// The `STORAGE_V` it was taken at.
    pub storage_v: u32,
    /// The file's size in bytes.
    pub size: u64,
    /// SHA-256 of the file, lowercase hex: what `shasum -a 256` prints.
    pub sha256: String,
    /// The build that took it.
    pub build_commit: String,
    /// The file.
    pub path: String,
}

impl From<&Snapshot> for VaultSnapshotItem {
    fn from(s: &Snapshot) -> Self {
        Self {
            id: s.id.clone(),
            kind: s.meta.kind.into(),
            created_at_ms: i64::try_from(s.meta.created_at_ms).unwrap_or(i64::MAX),
            storage_v: s.meta.storage_v,
            size: s.meta.size,
            sha256: s.meta.sha256.clone(),
            build_commit: s.meta.build_commit.clone(),
            path: s.path.to_string_lossy().into_owned(),
        }
    }
}

/// What checking a snapshot found.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct VaultSnapshotCheck {
    /// Every check passed.
    pub sound: bool,
    /// SHA-256 of the file, lowercase hex.
    pub sha256: String,
    /// One line per problem found, in the order checked; empty when sound.
    pub problems: Vec<String>,
}

/// The snapshots of the vault in `vault_dir`, newest first. Read with
/// nothing open; see [`sunrise_core::Core::list_snapshots`].
#[uniffi::export]
#[must_use]
pub fn vault_snapshots(vault_dir: String) -> Vec<VaultSnapshotItem> {
    Core::list_snapshots(&PathBuf::from(vault_dir))
        .iter()
        .map(VaultSnapshotItem::from)
        .collect()
}

/// Put the snapshot `id` back in the place of the closed vault in
/// `vault_dir`, and return where the vault it replaced was moved; see
/// [`sunrise_core::Core::restore_snapshot`]. Open it again with
/// [`SunriseCore::open`].
///
/// # Errors
///
/// [`BindingError::VaultBusy`] while the vault is open;
/// [`BindingError::Core`] for an unknown id or a move that failed.
#[uniffi::export]
pub fn restore_vault_snapshot(
    vault_dir: String,
    id: String,
) -> Result<Option<String>, BindingError> {
    let cfg = CoreConfig::production(PathBuf::from(vault_dir), String::new())
        .with_build_commit(crate::build_info::BUILD_DESCRIBE);
    let replaced = Core::restore_snapshot(&cfg, &id).map_err(open_failed)?;
    Ok(replaced.map(|p| p.to_string_lossy().into_owned()))
}

#[uniffi::export(async_runtime = "tokio")]
impl SunriseCore {
    /// Open the snapshot `id` of the vault at `vault_dir` as a read-only
    /// core, beside the live one: queries answer from the snapshot, and every
    /// write raises [`BindingError::ReadOnlySnapshot`]. It never syncs,
    /// compacts or locks anything. See [`sunrise_core::Core::open_snapshot`].
    ///
    /// # Errors
    ///
    /// [`BindingError::VaultTooNew`] for a snapshot a newer build took;
    /// [`BindingError::Core`] for an unknown id or a key that does not open
    /// it.
    #[uniffi::constructor]
    pub async fn open_snapshot(
        vault_dir: String,
        vault_root: Vec<u8>,
        app_version: String,
        id: String,
    ) -> Result<Arc<Self>, BindingError> {
        let root = vault_root_bytes(&vault_root)?;
        let cfg = CoreConfig::production(PathBuf::from(vault_dir), app_version)
            .with_build_commit(crate::build_info::BUILD_DESCRIBE);
        let core = Core::open_snapshot(
            cfg,
            Unlock::DevicePaired {
                root: VaultRootKey::from_bytes(root),
                paired: None,
            },
            &id,
        )
        .await
        .map_err(open_failed)?;
        Ok(Self::wrap(core))
    }

    /// Take a snapshot of the vault now, which retention never prunes.
    ///
    /// # Errors
    ///
    /// [`BindingError::ReadOnlySnapshot`] on a snapshot's view;
    /// [`BindingError::Core`] when it cannot be written.
    pub fn create_snapshot(&self) -> Result<VaultSnapshotItem, BindingError> {
        Ok(VaultSnapshotItem::from(&self.inner.create_snapshot()?))
    }

    /// This vault's snapshots, newest first.
    #[must_use]
    pub fn snapshots(&self) -> Vec<VaultSnapshotItem> {
        self.inner
            .snapshots()
            .iter()
            .map(VaultSnapshotItem::from)
            .collect()
    }

    /// Check the snapshot `id`: its pages and its SHA-256 against its
    /// sidecar. The file is read, never changed.
    ///
    /// # Errors
    ///
    /// [`BindingError::Core`] for an unknown id or a file that cannot be read.
    pub fn verify_snapshot(&self, id: String) -> Result<VaultSnapshotCheck, BindingError> {
        let v = self.inner.verify_snapshot(&id)?;
        Ok(VaultSnapshotCheck {
            sound: v.is_ok(),
            sha256: v.sha256,
            problems: v.problems.iter().map(ToString::to_string).collect(),
        })
    }

    /// The snapshot this core is a read-only view of, or `None` for the
    /// vault itself.
    #[must_use]
    pub fn viewed_snapshot(&self) -> Option<VaultSnapshotItem> {
        self.inner.viewed_snapshot().map(VaultSnapshotItem::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: [u8; 32] = [3; 32];

    #[tokio::test]
    async fn a_snapshot_is_taken_listed_verified_viewed_and_restored() {
        let dir = tempfile::tempdir().unwrap();
        let vault_dir = dir.path().to_string_lossy().into_owned();
        let core = SunriseCore::open(vault_dir.clone(), ROOT.to_vec(), "t".into(), None)
            .await
            .unwrap();
        // The open took the daily one.
        assert_eq!(core.snapshots().len(), 1);
        let snap = core.create_snapshot().unwrap();
        assert_eq!(snap.kind, VaultSnapshotKind::Manual);
        assert_eq!(vault_snapshots(vault_dir.clone()).len(), 2);
        let check = core.verify_snapshot(snap.id.clone()).unwrap();
        assert!(check.sound, "{:?}", check.problems);
        assert_eq!(check.sha256, snap.sha256);
        assert!(core.viewed_snapshot().is_none());

        let view = SunriseCore::open_snapshot(
            vault_dir.clone(),
            ROOT.to_vec(),
            "t".into(),
            snap.id.clone(),
        )
        .await
        .unwrap();
        assert_eq!(view.viewed_snapshot().map(|s| s.id), Some(snap.id.clone()));
        assert!(matches!(
            view.create_snapshot(),
            Err(BindingError::ReadOnlySnapshot(_))
        ));

        assert!(matches!(
            restore_vault_snapshot(vault_dir.clone(), snap.id.clone()),
            Err(BindingError::VaultBusy(_))
        ));
        core.inner.shutdown().await;
        drop(core);
        drop(view);
        let aside = restore_vault_snapshot(vault_dir, snap.id).unwrap();
        assert!(aside.is_some_and(|p| p.ends_with("vault.db.replaced-1")));
    }
}
