//! Which vault this is, with no key: its identity card, and the vaults set
//! aside beside it.
//!
//! The files are `sunrise-storage`'s ([`sunrise_storage::vault_card`],
//! [`sunrise_storage::set_aside`]). What this adds is the card an open
//! writes, and the vault locks, so that nothing moves or deletes a vault
//! another process has open.

use std::path::{Path, PathBuf};

use sunrise_storage::{CardStamp, Db, SetAsideVault, VaultFacts};

use super::{Core, CoreError};
use crate::config::CoreConfig;

/// Whether `dir` holds anything: a directory an open or a lock would find
/// something in.
fn occupied(dir: &Path) -> bool {
    dir.read_dir().is_ok_and(|mut d| d.next().is_some())
}

impl Core {
    /// Record this open in the vault's card. A card that cannot be written
    /// is logged: nothing opens a vault by it, so it never fails the open.
    /// The web vault has no files beside it and keeps none.
    pub(super) fn record_open_in_card(&self) {
        if cfg!(all(target_family = "wasm", target_os = "unknown")) {
            return;
        }
        let stamp = CardStamp {
            now_ms: self.cfg.clock.now_ms(),
            app_version: &self.cfg.app,
            build_commit: &self.cfg.build_commit,
            device_name: Some(&self.engine.keychain().nickname()),
        };
        if let Err(e) = Db::record_open_in_card(&self.cfg.vault_dir, stamp) {
            tracing::warn!(
                ev = "core.vault_card.write_failed",
                cause = %e,
                "the vault's identity card could not be written; the vault opens without it"
            );
        }
    }

    /// What can be said about the vault in `vault_dir` without its key:
    /// its card, or its files where there is none ([`Db::vault_facts`]).
    /// Read with nothing open.
    #[must_use]
    pub fn vault_facts(vault_dir: &Path) -> VaultFacts {
        Db::vault_facts(vault_dir)
    }

    /// The vaults moved aside beside the one in `vault_dir`
    /// ([`Self::set_vault_aside`]), the latest first.
    #[must_use]
    pub fn set_aside_vaults(vault_dir: &Path) -> Vec<SetAsideVault> {
        Db::set_aside_vaults(vault_dir)
    }

    /// Put the vault set aside at `aside` back in `cfg.vault_dir`, and
    /// return where the vault it displaced was set aside, if there was one
    /// ([`Db::restore_set_aside`]). Nothing is deleted.
    ///
    /// # Errors
    /// [`CoreError::VaultLock`] while either vault is open, and nothing is
    /// moved; [`sunrise_storage::DbError::Restore`] for a path that is not
    /// one of the vault's set-aside ones, or a move that failed.
    pub fn restore_set_aside(cfg: &CoreConfig, aside: &Path) -> Result<Option<PathBuf>, CoreError> {
        // Taken to prove nothing has either open, and let go before the
        // move, as `set_vault_aside` explains.
        if occupied(&cfg.vault_dir) {
            drop(Self::lock_closed_vault(cfg)?);
        }
        Self::lock_set_aside(cfg, aside)?;
        Ok(Db::restore_set_aside(&cfg.vault_dir, aside)?)
    }

    /// Delete the vault set aside at `aside` for good
    /// ([`Db::delete_set_aside`]). The one operation here that destroys a
    /// vault, so a client asks for it in words typed out, and deletes the
    /// root it kept for that vault with it.
    ///
    /// # Errors
    /// [`CoreError::VaultLock`] while that vault is open, and nothing is
    /// deleted; [`sunrise_storage::DbError::DeleteSetAside`] for a path that
    /// is not one of the vault's set-aside ones, or a delete that failed.
    pub fn delete_set_aside(cfg: &CoreConfig, aside: &Path) -> Result<(), CoreError> {
        Self::lock_set_aside(cfg, aside)?;
        Ok(Db::delete_set_aside(&cfg.vault_dir, aside)?)
    }

    /// Prove nothing has the vault set aside at `aside` open. A path that is
    /// not listed is not locked, because taking a lock writes its file; the
    /// operation after this refuses it.
    fn lock_set_aside(cfg: &CoreConfig, aside: &Path) -> Result<(), CoreError> {
        if Db::set_aside_vaults(&cfg.vault_dir)
            .iter()
            .any(|v| v.facts.path == aside)
        {
            let mut at = cfg.clone();
            at.vault_dir = aside.to_path_buf();
            drop(Self::lock_closed_vault(&at)?);
        }
        Ok(())
    }
}
