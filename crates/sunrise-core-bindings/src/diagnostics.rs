//! What a diagnostics export says about the open vault.
//!
//! The Apple apps' Export Diagnostics bundles the log directory, the
//! [`crate::build_info::build_report`] and [`SunriseCore::vault_diagnostics`]
//! into one archive for a bug report. Everything here is a version, a time or
//! a commit: nothing a user wrote, and nothing that names their data.

use sunrise_cbor::version::STORAGE_V;
use sunrise_core::MigrationRecord;

use crate::error::BindingError;
use crate::SunriseCore;

#[uniffi::export]
impl SunriseCore {
    /// The open vault's format and its migration history, as plain lines:
    /// the `storage_v` this build reads and writes, then every migration the
    /// vault recorded, oldest first, with when it ran and the commit of the
    /// build that ran it.
    pub fn vault_diagnostics(&self) -> Result<String, BindingError> {
        Ok(vault_lines(STORAGE_V, &self.inner.migration_history()?))
    }
}

/// [`SunriseCore::vault_diagnostics`] for any history.
fn vault_lines(storage_v: u16, history: &[MigrationRecord]) -> String {
    let mut lines = vec![format!("storage_v {storage_v}")];
    if history.is_empty() {
        lines.push("migrations: none recorded".to_owned());
    } else {
        lines.push("migrations (storage_v, applied at, commit):".to_owned());
        for record in history {
            let at = i64::try_from(record.applied_at_ms)
                .ok()
                .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
                .map_or_else(|| record.applied_at_ms.to_string(), |t| t.to_string());
            lines.push(format!("  {} {at} {}", record.storage_v, record.commit));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lines_name_the_format_and_every_migration_in_order() {
        let history = [
            MigrationRecord {
                storage_v: 61,
                applied_at_ms: 1_700_000_000_000,
                commit: "abc".into(),
            },
            MigrationRecord {
                storage_v: 62,
                applied_at_ms: 1_700_000_060_000,
                commit: "def-dirty".into(),
            },
        ];
        assert_eq!(
            vault_lines(62, &history),
            "storage_v 62\n\
             migrations (storage_v, applied at, commit):\n  \
             61 2023-11-14T22:13:20Z abc\n  \
             62 2023-11-14T22:14:20Z def-dirty"
        );
    }

    #[test]
    fn a_vault_with_no_history_says_so() {
        assert_eq!(
            vault_lines(61, &[]),
            "storage_v 61\nmigrations: none recorded"
        );
    }
}
