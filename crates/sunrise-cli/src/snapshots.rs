//! `sunrise snapshot create|list|verify <id>|restore <id>`, and the read-only
//! view `--snapshot <id>` runs a command against
//! (`docs/04-storage/snapshots.md`).
//!
//! `list` and `restore` run with the vault closed: `restore` needs it closed,
//! and `list` is what a user reaches for when it will not open. `create` and
//! `verify` run against the open vault, whose key reads the snapshot.

use std::path::Path;

use sunrise_core::{Core, CoreConfig, Snapshot};

use crate::i18n::strings;

/// One `sunrise snapshot list` line: `<id>  <kind>  <created at>
/// storage_v=<n>  <bytes> bytes  sha256=<hex>`. A record a script reads, so
/// not a catalog message.
#[must_use]
pub fn line(s: &Snapshot) -> String {
    format!(
        // i18n-exempt: the record above
        "{}  {}  {}  storage_v={}  {} bytes  sha256={}",
        s.id,
        s.meta.kind.as_str(),
        s.meta.created_at,
        s.meta.storage_v,
        s.meta.size,
        s.meta.sha256
    )
}

/// `sunrise snapshot list`: the snapshots of the vault in `vault_dir`,
/// newest first, one [`line()`] each.
#[must_use]
pub fn list(vault_dir: &Path) -> Vec<String> {
    Core::list_snapshots(vault_dir).iter().map(line).collect()
}

/// `sunrise snapshot restore <id>`: put the snapshot back in the place of the
/// closed vault in `vault_dir`; the vault it replaces is moved aside.
///
/// # Errors
/// The vault is open, or there is no such snapshot, or a move failed.
pub fn restore(vault_dir: &Path, app: &str, id: &str) -> Result<String, String> {
    let cfg = CoreConfig::production(vault_dir.to_path_buf(), app.to_owned())
        .with_build_commit(crate::stamp::DESCRIBE);
    let replaced = Core::restore_snapshot(&cfg, id).map_err(|e| e.to_string())?;
    Ok(match replaced {
        Some(aside) => strings::snapshot::restored(id, &aside.display().to_string()),
        None => strings::snapshot::restored_alone(id),
    })
}

/// `sunrise snapshot create`, against the open vault.
///
/// # Errors
/// The snapshot could not be written.
pub fn create(core: &Core) -> Result<String, String> {
    let snap = core.create_snapshot().map_err(|e| e.to_string())?;
    Ok(strings::snapshot::created(&snap.id))
}

/// `sunrise snapshot verify <id>`, against the open vault: the lines to print
/// and whether it passed.
///
/// # Errors
/// No such snapshot, or a file that cannot be read at all.
pub fn verify(core: &Core, id: &str) -> Result<(Vec<String>, bool), String> {
    let v = core.verify_snapshot(id).map_err(|e| e.to_string())?;
    if v.is_ok() {
        return Ok((vec![strings::snapshot::verified(id, &v.sha256)], true));
    }
    let mut lines = vec![strings::snapshot::failed(id)];
    lines.extend(v.problems.iter().map(|p| format!("  - {p}")));
    Ok((lines, false))
}

/// The subcommands `--snapshot` refuses before opening anything: each one
/// writes, syncs, or touches files beside the vault, which a read-only view
/// of a snapshot must not. Every other write is refused by the view itself
/// (`CoreError::ReadOnlySnapshot`).
#[must_use]
pub fn refused_on_snapshot(sub: &str, rest: &[String]) -> bool {
    match sub {
        "vault" | "login" | "logout" | "bootstrap" | "sync" | "pair" | "recover" | "rebuild"
        | "backups" | "snapshot" | "identity" | "share" | "accept" | "attachment" | "undo"
        | "redo" | "import" => true,
        "tz" => rest.first().is_some_and(|v| v == "set" || v == "clear"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_file_touching_commands_are_refused_on_a_snapshot() {
        let none: [String; 0] = [];
        assert!(refused_on_snapshot("sync", &none));
        assert!(refused_on_snapshot("tz", &["set".to_owned()]));
        assert!(!refused_on_snapshot("tz", &none));
        assert!(!refused_on_snapshot("today", &none));
        assert!(!refused_on_snapshot("export", &["all".to_owned()]));
    }

    #[test]
    fn a_directory_with_no_vault_lists_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(list(dir.path()).is_empty());
    }
}
