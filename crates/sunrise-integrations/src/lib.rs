//! External integrations.
//!
//! Implements `docs/09-integrations/`. Today it ships:
//!
//! - [`ical`]: RFC 5545 reading and writing (a subset; see the module docs
//!   for exactly which one), with [`ical_map`] lowering a `VEVENT` onto a
//!   `Block` and [`ical_vault`] driving that into a live vault. `sunrise ical
//!   import` / `sunrise ical export` and the macOS app's menu items are the
//!   two callers.
//! - [`gcal`]: Google Calendar PKCE, token refresh and change detection,
//!   implemented against an injected HTTP transport so OAuth tokens stay
//!   on-device. Nothing calls it yet: it has no consumer, no storage and no
//!   UI ([#4](https://github.com/justin13888/Sunrise/issues/4)).
//!
//! [`IntegrationProvider`] is declared and has no implementor. The live iCal
//! path is driven directly through [`ical_vault`]'s `import` / `export` by the
//! CLI and the UniFFI seam, not through the trait.

#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![allow(
    clippy::doc_markdown,
    clippy::missing_errors_doc,
    clippy::module_name_repetitions,
    clippy::useless_format,
    clippy::uninlined_format_args,
    clippy::format_push_string,
    clippy::needless_pass_by_value,
    clippy::missing_const_for_fn
)]

pub mod gcal;
pub mod ical;
pub mod ical_map;
pub mod ical_vault;

use async_trait::async_trait;
use thiserror::Error;

/// Catalog of integration kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntegrationKind {
    /// Google Calendar.
    GoogleCalendar,
    /// iCalendar / RFC 5545.
    ICalendar,
}

/// Run-time error from an integration.
#[derive(Debug, Error)]
pub enum IntegrationError {
    /// Auth failure (token expired, scope insufficient).
    #[error("auth: {0}")]
    Auth(String),
    /// Provider returned a hard error (rate limit, server error).
    #[error("provider: {0}")]
    Provider(String),
    /// Decode of a calendar payload failed.
    #[error("decode: {0}")]
    Decode(String),
    /// The payload is larger than this build reads.
    #[error("too large: the most that is read is {} MB", .limit / (1024 * 1024))]
    TooLarge {
        /// The most that is read, in bytes.
        limit: usize,
    },
    /// IO failure on local files.
    #[error("io: {0}")]
    Io(String),
    /// The vault refused a read or a write.
    #[error("core: {0}")]
    Core(String),
}

/// Pluggable integration runner: the intended shape
/// ([#4](https://github.com/justin13888/Sunrise/issues/4)), with no
/// implementor. A run would return a summary of what it did (counts of
/// imported / exported / skipped items); no `int.run.ok` is emitted.
#[async_trait]
pub trait IntegrationProvider: Send + Sync + std::fmt::Debug {
    /// Kind discriminator.
    fn kind(&self) -> IntegrationKind;

    /// Run a sync cycle. Returns counts.
    async fn run(&self) -> Result<RunSummary, IntegrationError>;
}

/// Per-run summary.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RunSummary {
    /// Items imported (created locally).
    pub imported: u32,
    /// Items exported (created remotely).
    pub exported: u32,
    /// Items skipped (already-in-sync).
    pub skipped: u32,
    /// Items that failed to import/export.
    pub failed: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_summary_round_trips() {
        let s = RunSummary {
            imported: 1,
            exported: 2,
            skipped: 3,
            failed: 0,
        };
        let j = serde_json::to_string(&s).unwrap();
        let back: RunSummary = serde_json::from_str(&j).unwrap();
        assert_eq!(back, s);
    }
}
