//! `sunrise vault info|reset --yes|restore <dir>`: which vault this is, and
//! starting over without losing it.
//!
//! All three run with the vault closed and without its key, because they are
//! what a user reaches for when it will not open or its key is gone. The
//! facts and the moves are the core's ([`Core::vault_facts`],
//! [`Core::set_vault_aside`], [`Core::restore_set_aside`]), the ones the
//! Apple app uses. A vault's key needs no moving: the keystore files it
//! under the id in the vault's own `vault-id`, which travels with the
//! directory.

use std::path::Path;

use sunrise_core::{Core, CoreConfig, VaultFacts};

use crate::i18n::strings;
use crate::vault;

/// `ms` since the epoch as RFC 3339 UTC, or `unknown`.
fn when(ms: Option<u64>) -> String {
    ms.and_then(|ms| i64::try_from(ms).ok())
        .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
        .map_or_else(|| "unknown".to_owned(), |t| t.to_string())
}

/// `facts` as `key=value` lines. A record a script reads, so not catalog
/// messages.
fn lines(facts: &VaultFacts) -> Vec<String> {
    let card = facts.card.as_ref();
    let text = |v: Option<&str>| v.filter(|v| !v.is_empty()).unwrap_or("unknown").to_owned();
    vec![
        format!("path={}", facts.path.display()),
        format!("id={}", text(facts.fingerprint.as_deref())),
        format!("created={}", when(facts.created_at_ms)),
        format!("last_opened={}", when(facts.last_opened_at_ms)),
        format!("app_version={}", text(card.map(|c| c.app_version.as_str()))),
        format!("build={}", text(card.map(|c| c.build_commit.as_str()))),
        format!(
            "device={}",
            text(card.and_then(|c| c.device_name.as_deref()))
        ),
        format!("size_bytes={}", facts.size_bytes),
        format!("snapshots={}", facts.n_snapshots),
        format!("last_snapshot={}", when(facts.last_snapshot_at_ms)),
    ]
}

/// `facts` as a JSON object. Times are Unix milliseconds or null.
fn json(facts: &VaultFacts) -> serde_json::Value {
    let card = facts.card.as_ref();
    serde_json::json!({
        "path": facts.path.display().to_string(),
        "id": facts.fingerprint,
        "created_at_ms": facts.created_at_ms,
        "last_opened_at_ms": facts.last_opened_at_ms,
        "app_version": card.map(|c| &c.app_version),
        "build": card.map(|c| &c.build_commit),
        "device": card.and_then(|c| c.device_name.as_ref()),
        "size_bytes": facts.size_bytes,
        "snapshots": facts.n_snapshots,
        "last_snapshot_at_ms": facts.last_snapshot_at_ms,
    })
}

fn info(vault_dir: &Path, as_json: bool) -> Result<Vec<String>, String> {
    let facts = Core::vault_facts(vault_dir);
    let here = vault_dir.join("vault.db").exists();
    let aside = Core::set_aside_vaults(vault_dir);
    if as_json {
        let doc = serde_json::json!({
            "vault": here.then(|| json(&facts)),
            "set_aside": aside.iter().map(|v| json(&v.facts)).collect::<Vec<_>>(),
        });
        return serde_json::to_string_pretty(&doc)
            .map(|s| vec![s])
            .map_err(|e| e.to_string());
    }
    if !here && aside.is_empty() {
        return Err(strings::vault_command::none(
            &vault_dir.display().to_string(),
        ));
    }
    let mut out = if here { lines(&facts) } else { Vec::new() };
    for v in &aside {
        if !out.is_empty() {
            out.push(String::new());
        }
        out.push(format!("set_aside={}", v.n));
        out.extend(lines(&v.facts));
    }
    Ok(out)
}

/// Update the keystore's listing after a move. A listing that cannot be
/// written costs a stale row in `sunrise vaults`, never the move that
/// already happened.
fn relist(keystore: &Path, dir: &Path) {
    let _ = vault::relocate(keystore, dir);
}

/// Run `sunrise vault <rest>` against the vault in `vault_dir`, whose key is
/// in `keystore`, and return the lines to print.
///
/// # Errors
/// A usage error, no vault, a `reset` without `--yes`, or a move the core
/// refused: the vault is open, or the path is not one of its set-aside ones.
pub fn run(
    vault_dir: &Path,
    keystore: &Path,
    app: &str,
    rest: &[String],
    as_json: bool,
) -> Result<Vec<String>, String> {
    let cfg = CoreConfig::production(vault_dir.to_path_buf(), app.to_owned())
        .with_build_commit(crate::stamp::DESCRIBE);
    let args: Vec<&str> = rest.iter().map(String::as_str).collect();
    let shown = vault_dir.display().to_string();
    match args.as_slice() {
        ["info"] => info(vault_dir, as_json),
        ["reset"] | ["reset", "--yes"] => {
            // Before anything takes a lock, which would write into a
            // directory that holds no vault.
            if !vault_dir.join("vault.db").exists() {
                return Err(strings::vault_command::none(&shown));
            }
            if args.len() == 1 {
                let id = Core::vault_facts(vault_dir).fingerprint.unwrap_or_default();
                return Err(strings::vault_command::confirm(&id, &shown));
            }
            let aside = Core::set_vault_aside(&cfg).map_err(|e| e.to_string())?;
            relist(keystore, &aside);
            Ok(vec![strings::vault_command::reset(
                &aside.display().to_string(),
            )])
        }
        ["restore", path] => {
            // A bare name is one `sunrise vault info` printed the directory
            // of: resolve it beside the vault, not in the cwd.
            let path = Path::new(path);
            let aside = if path.is_absolute() {
                path.to_path_buf()
            } else {
                vault_dir.with_file_name(path.file_name().unwrap_or_default())
            };
            let displaced = Core::restore_set_aside(&cfg, &aside).map_err(|e| e.to_string())?;
            relist(keystore, vault_dir);
            Ok(vec![match displaced {
                Some(to) => {
                    relist(keystore, &to);
                    strings::vault_command::restored(&shown, &to.display().to_string())
                }
                None => strings::vault_command::restored_alone(&shown),
            }])
        }
        _ => Err(strings::vault_command::usage()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_core::{SystemRng, Unlock};
    use sunrise_crypto::keys::VaultRootKey;

    async fn open(dir: &Path, keys: &Path) {
        let root = vault::open_or_create(dir, keys, &SystemRng).unwrap();
        let cfg = CoreConfig::production(dir.to_path_buf(), "9.9.9");
        let unlock = Unlock::DevicePaired {
            root: VaultRootKey::from_bytes(root),
            paired: None,
        };
        Core::open(cfg, unlock)
            .await
            .unwrap()
            .close()
            .await
            .unwrap();
    }

    fn vault(dir: &Path, keys: &Path, args: &[&str]) -> Result<Vec<String>, String> {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        run(dir, keys, "9.9.9", &args, false)
    }

    fn id(dir: &Path) -> String {
        Core::vault_facts(dir).fingerprint.unwrap()
    }

    #[tokio::test]
    async fn a_reset_vault_opens_again_once_it_is_put_back() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, keys) = (tmp.path().join("vault"), tmp.path().join("keys"));
        open(&dir, &keys).await;
        let old = id(&dir);

        let refused = vault(&dir, &keys, &["reset"]).unwrap_err();
        assert!(refused.contains(&old), "{refused}");
        assert!(dir.exists(), "nothing moves without --yes");

        vault(&dir, &keys, &["reset", "--yes"]).unwrap();
        assert!(!dir.exists());
        open(&dir, &keys).await;
        let new = id(&dir);
        assert_ne!(new, old);

        let info = vault(&dir, &keys, &["info"]).unwrap().join("\n");
        assert!(info.contains(&format!("id={old}")), "{info}");
        assert!(info.contains(&format!("id={new}")), "{info}");

        vault(&dir, &keys, &["restore", "vault.set-aside-1"]).unwrap();
        assert_eq!(id(&dir), old);
        // Its key is still found by the id that travelled with it.
        open(&dir, &keys).await;
        let listed = vault::registered(&keys);
        assert_eq!(listed.len(), 2);
        for row in &listed {
            assert!(row.path.exists(), "{row:?}");
        }
        assert_ne!(listed[0].path, listed[1].path);
    }

    #[test]
    fn a_directory_with_no_vault_is_left_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("vault");
        for args in [&["info"][..], &["reset"], &["reset", "--yes"]] {
            assert_eq!(
                vault(&dir, tmp.path(), args).unwrap_err(),
                strings::vault_command::none(&dir.display().to_string())
            );
        }
        assert!(!dir.exists());
        assert!(vault(&dir, tmp.path(), &["restore", "vault.set-aside-1"]).is_err());
        assert_eq!(
            vault(&dir, tmp.path(), &["delete"]).unwrap_err(),
            strings::vault_command::usage()
        );
    }
}
