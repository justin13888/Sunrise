//! The vaults moved aside beside a vault ([`Db::set_vault_dir_aside`]):
//! listing them, putting one back, and deleting one for good.
//!
//! `<vault>.set-aside-<n>` is the only name this module answers to. A path a
//! caller hands in is matched against the listing, never trusted, so nothing
//! here can move or delete a directory the core did not name.

use std::fs;
use std::path::{Path, PathBuf};

use crate::backup::{parent_of, sibling, sync_parent};
use crate::db::{Db, DbError};
use crate::vault_card::VaultFacts;

/// What follows the vault directory's name in a set-aside one's.
const SET_ASIDE: &str = ".set-aside-";

/// One vault moved aside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetAsideVault {
    /// The `<n>` of `<vault>.set-aside-<n>`.
    pub n: u32,
    /// What its files say about it.
    pub facts: VaultFacts,
}

impl SetAsideVault {
    /// What a person types to delete this vault for good: its fingerprint,
    /// or its directory's name when it has none. Something on the row being
    /// deleted, so it cannot be typed from habit.
    #[must_use]
    pub fn confirm_phrase(&self) -> String {
        self.facts.fingerprint.clone().unwrap_or_else(|| {
            self.facts
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
    }

    /// Whether `typed` is [`Self::confirm_phrase`], whatever its case and
    /// the space around it.
    #[must_use]
    pub fn confirmed_by(&self, typed: &str) -> bool {
        let phrase = self.confirm_phrase();
        !phrase.is_empty() && typed.trim().eq_ignore_ascii_case(&phrase)
    }
}

/// The `n` of `name` when it is `<vault_name>.set-aside-<n>` exactly as
/// [`Db::set_vault_dir_aside`] writes it.
fn number_of(vault_name: &str, name: &str) -> Option<u32> {
    let digits = name.strip_prefix(vault_name)?.strip_prefix(SET_ASIDE)?;
    let n: u32 = digits.parse().ok()?;
    (n >= 1 && n.to_string() == digits).then_some(n)
}

/// Whether `path` is a directory itself, not a link to one.
fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

impl Db {
    /// The vaults moved aside beside the vault directory `dir`, the latest
    /// number first.
    #[must_use]
    pub fn set_aside_vaults(dir: &Path) -> Vec<SetAsideVault> {
        let Some(vault_name) = dir.file_name().and_then(|n| n.to_str()) else {
            return Vec::new();
        };
        let Ok(entries) = fs::read_dir(parent_of(dir)) else {
            return Vec::new();
        };
        let mut found: Vec<SetAsideVault> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name();
                let n = number_of(vault_name, name.to_str()?)?;
                let path = dir.with_file_name(&name);
                is_real_dir(&path).then(|| SetAsideVault {
                    n,
                    facts: Self::vault_facts(&path),
                })
            })
            .collect();
        found.sort_by_key(|v| std::cmp::Reverse(v.n));
        found
    }

    /// Whether `dir` holds anything at all. An empty directory is no vault,
    /// and taking its lock would write into it.
    #[must_use]
    pub fn holds_a_vault(dir: &Path) -> bool {
        fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_some())
    }

    /// Whether `aside` is one [`Self::set_aside_vaults`] lists for `dir`.
    fn check_set_aside(dir: &Path, aside: &Path) -> std::io::Result<()> {
        let listed = dir
            .file_name()
            .and_then(|n| n.to_str())
            .zip(aside.file_name().and_then(|n| n.to_str()))
            .is_some_and(|(vault, name)| number_of(vault, name).is_some())
            && parent_of(aside) == parent_of(dir)
            && is_real_dir(aside);
        if listed {
            return Ok(());
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "not a vault set aside beside this one",
        ))
    }

    /// Put the vault set aside at `aside` back at `dir`, moving whatever
    /// vault is there aside first, and return where that went. Nothing is
    /// deleted. A put-back that fails moves the vault it displaced back.
    ///
    /// The caller has checked that nothing has either vault open.
    ///
    /// # Errors
    /// [`DbError::Restore`], naming `aside`, when it is not one of `dir`'s
    /// set-aside vaults or a move fails.
    pub fn restore_set_aside(dir: &Path, aside: &Path) -> Result<Option<PathBuf>, DbError> {
        let fail = |source: std::io::Error| DbError::Restore {
            backup: aside.to_path_buf(),
            source,
        };
        Self::check_set_aside(dir, aside).map_err(fail)?;
        // An empty directory is no vault: an open or a lock that found
        // nothing leaves one. `remove_dir` refuses one that holds anything.
        let displaced = if dir.exists() && fs::remove_dir(dir).is_err() {
            Some(Self::set_vault_dir_aside(dir)?)
        } else {
            None
        };
        if let Err(e) = fs::rename(aside, dir) {
            if let Some(displaced) = &displaced {
                fs::rename(displaced, dir).map_err(fail)?;
            }
            return Err(fail(e));
        }
        sync_parent(dir).map_err(fail)?;
        tracing::info!(
            ev = "db.set_aside.restored",
            "put a vault set aside back in its place"
        );
        Ok(displaced)
    }

    /// Delete the vault set aside at `aside`, whole and for good.
    ///
    /// It is renamed out of the listing first, so a delete cut short never
    /// leaves half a vault offered as one to put back; what a crash leaves
    /// under that name the next delete removes.
    ///
    /// # Errors
    /// [`DbError::DeleteSetAside`] when it is not one of `dir`'s set-aside
    /// vaults, or cannot be removed.
    pub fn delete_set_aside(dir: &Path, aside: &Path) -> Result<(), DbError> {
        let fail = |source: std::io::Error| DbError::DeleteSetAside {
            path: aside.to_path_buf(),
            source,
        };
        Self::check_set_aside(dir, aside).map_err(fail)?;
        let doomed = sibling(dir, ".deleting");
        if is_real_dir(&doomed) {
            fs::remove_dir_all(&doomed).map_err(fail)?;
        }
        fs::rename(aside, &doomed).map_err(fail)?;
        fs::remove_dir_all(&doomed).map_err(fail)?;
        tracing::info!(
            ev = "db.set_aside.deleted",
            "deleted a vault that had been set aside"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory `name` in `parent` holding one file that says `body`.
    fn make(parent: &Path, name: &str, body: &str) -> PathBuf {
        let dir = parent.join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("vault.db"), body).unwrap();
        dir
    }

    fn body(dir: &Path) -> String {
        fs::read_to_string(dir.join("vault.db")).unwrap()
    }

    #[test]
    fn only_the_names_the_core_writes_are_listed() {
        let p = tempfile::tempdir().unwrap();
        let vault = p.path().join("vault");
        for name in [
            "vault.set-aside-1",
            "vault.set-aside-12",
            "vault.set-aside-0",
            "vault.set-aside-01",
            "vault.set-aside-",
            "vault.set-aside-2.old",
            "other.set-aside-3",
        ] {
            make(p.path(), name, "x");
        }
        fs::write(p.path().join("vault.set-aside-4"), "a file").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            p.path().join("other.set-aside-3"),
            p.path().join("vault.set-aside-5"),
        )
        .unwrap();
        let found: Vec<u32> = Db::set_aside_vaults(&vault).iter().map(|v| v.n).collect();
        assert_eq!(found, [12, 1]);
    }

    #[test]
    fn a_delete_is_confirmed_by_the_vaults_own_fingerprint() {
        let p = tempfile::tempdir().unwrap();
        let vault = p.path().join("vault");
        make(p.path(), "vault.set-aside-1", "sixteen bytes and more");
        make(p.path(), "vault.set-aside-2", "short");
        let found = Db::set_aside_vaults(&vault);
        // Too short to hold a salt, so it has no fingerprint.
        assert_eq!(found[0].confirm_phrase(), "vault.set-aside-2");
        let phrase = found[1].confirm_phrase();
        assert_eq!(phrase.len(), 9, "{phrase}");
        assert!(found[1].confirmed_by(&format!(" {} ", phrase.to_lowercase())));
        assert!(!found[1].confirmed_by(""));
        assert!(!found[1].confirmed_by("vault.set-aside-1"));
    }

    #[test]
    fn putting_one_back_moves_the_vault_there_aside() {
        let p = tempfile::tempdir().unwrap();
        let vault = make(p.path(), "vault", "new");
        let aside = make(p.path(), "vault.set-aside-1", "old");
        let displaced = Db::restore_set_aside(&vault, &aside).unwrap().unwrap();
        assert_eq!(body(&vault), "old");
        assert_eq!(body(&displaced), "new");
        assert!(!aside.exists());
    }

    #[test]
    fn putting_one_back_over_nothing_or_an_empty_directory_displaces_nothing() {
        for empty in [false, true] {
            let p = tempfile::tempdir().unwrap();
            let vault = p.path().join("vault");
            if empty {
                fs::create_dir(&vault).unwrap();
            }
            let aside = make(p.path(), "vault.set-aside-1", "old");
            assert_eq!(Db::restore_set_aside(&vault, &aside).unwrap(), None);
            assert_eq!(body(&vault), "old");
        }
    }

    #[test]
    fn a_delete_takes_that_vault_and_nothing_else() {
        let p = tempfile::tempdir().unwrap();
        let vault = make(p.path(), "vault", "live");
        let doomed = make(p.path(), "vault.set-aside-1", "old");
        let kept = make(p.path(), "vault.set-aside-2", "kept");
        // What a delete cut short left behind.
        make(p.path(), "vault.deleting", "half");
        Db::delete_set_aside(&vault, &doomed).unwrap();
        assert!(!doomed.exists());
        assert!(!p.path().join("vault.deleting").exists());
        assert_eq!(body(&vault), "live");
        assert_eq!(body(&kept), "kept");
    }

    #[test]
    fn a_path_the_core_did_not_name_is_neither_moved_nor_deleted() {
        let p = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let vault = make(p.path(), "vault", "live");
        let paths = [
            vault.clone(),
            make(p.path(), "documents", "x"),
            make(elsewhere.path(), "vault.set-aside-1", "x"),
            p.path().join("vault.set-aside-9"),
            p.path().join("vault.set-aside-1/.."),
        ];
        for path in &paths {
            assert!(Db::delete_set_aside(&vault, path).is_err(), "{path:?}");
            assert!(Db::restore_set_aside(&vault, path).is_err(), "{path:?}");
        }
        assert_eq!(body(&vault), "live");
        assert_eq!(body(&paths[1]), "x");
        assert_eq!(body(&paths[2]), "x");
    }
}
