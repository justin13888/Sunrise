//! What core this app embeds: the core train version and the protocol surfaces.
//!
//! ADR-0064 splits Sunrise into two version trains. The app's own
//! `MARKETING_VERSION` is the **app** train; the Rust code linked into it is
//! the **core** train, whose single source of truth is `[workspace.package]
//! version` in the root `Cargo.toml`. The two move independently, so an About
//! box or a diagnostics bundle that printed only the app version would not say
//! which core a bug report came from.
//!
//! Neither number carries compatibility meaning (ADR-0042 §1, unchanged by
//! ADR-0064). Compatibility is carried by the versioned surfaces, so they are
//! reported beside the core version rather than left for a reader to look up
//! from it. A client MUST NOT branch on any field here; it is for display and
//! for diagnostics.
//!
//! Neither number names a commit either, and a dogfooded build sits between
//! two releases. So `build.rs` stamps the crate with the commit it was built
//! from (`crates/sunrise-build-stamp`), and [`CoreBuildInfo::commit`] and
//! [`CoreBuildInfo::dirty`] carry it.

use sunrise_cbor::version::{
    CRYPTO_SUITE_V, DOC_SCHEMA_V, ENVELOPE_FORMAT_V, STORAGE_V, WIRE_PROTO_V,
};

/// The commit this library was built from: the full hash, or `unknown` for a
/// build with no git checkout and no `SUNRISE_BUILD_COMMIT`.
pub const BUILD_COMMIT: &str = env!("SUNRISE_GIT_SHA");

/// Tracked files differed from [`BUILD_COMMIT`] when it was built.
pub const BUILD_DIRTY: bool = matches!(env!("SUNRISE_GIT_DIRTY").as_bytes(), b"true");

/// [`BUILD_COMMIT`], with `-dirty` when [`BUILD_DIRTY`]: the one string a
/// vault's migration history (`CoreConfig::build_commit`) and a log line
/// record for this build.
pub const BUILD_DESCRIBE: &str = env!("SUNRISE_GIT_DESCRIBE");

/// The core train version this build embeds, and the protocol surface
/// versions it speaks.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CoreBuildInfo {
    /// The core train version, `CARGO_PKG_VERSION` of this crate, which every
    /// workspace crate inherits from `[workspace.package]`.
    pub core_version: String,
    /// `WIRE_PROTO_V`: frame layout, message kinds and error codes.
    pub wire_proto_v: u16,
    /// `ENVELOPE_FORMAT_V`: the envelope container format this build writes.
    pub envelope_format_v: u16,
    /// `DOC_SCHEMA_V`: the document schema this build writes.
    pub doc_schema_v: u16,
    /// `CRYPTO_SUITE_V`: the cryptographic suite.
    pub crypto_suite_v: u16,
    /// `STORAGE_V`: the local vault's on-disk schema.
    pub storage_v: u16,
    /// The commit the core was built from, [`BUILD_COMMIT`]: a full hash, or
    /// `unknown`.
    pub commit: String,
    /// Tracked files differed from `commit` when it was built,
    /// [`BUILD_DIRTY`]. A dirty build is not reproducible from the commit
    /// alone.
    pub dirty: bool,
}

/// The core version and protocol surfaces this build embeds.
///
/// A plain function rather than a method on the core handle: it describes the
/// compiled library, so it is answerable before any vault is open, which is
/// when an About box or a failed-open diagnostic needs it.
#[uniffi::export]
#[must_use]
pub fn core_build_info() -> CoreBuildInfo {
    CoreBuildInfo {
        core_version: env!("CARGO_PKG_VERSION").to_owned(),
        wire_proto_v: WIRE_PROTO_V,
        envelope_format_v: ENVELOPE_FORMAT_V,
        doc_schema_v: DOC_SCHEMA_V,
        crypto_suite_v: CRYPTO_SUITE_V,
        storage_v: STORAGE_V,
        commit: BUILD_COMMIT.to_owned(),
        dirty: BUILD_DIRTY,
    }
}

/// The lines a bug report opens with: the app's version and build number, the
/// core it embeds, the commit, and the protocol surfaces. What Settings ›
/// About copies, and the head of the diagnostics a failed vault open copies.
///
/// `app_commit` is the commit the app's own code was built from (its
/// `SunriseCommit` Info.plist key). It is named on a line of its own only when
/// it is known and differs from the core's, which is what a stale
/// xcframework looks like. Plain and untranslated, for whoever reads the
/// report.
#[uniffi::export]
#[must_use]
pub fn build_report(app_version: String, app_build: String, app_commit: String) -> String {
    report_lines(&app_version, &app_build, &app_commit, &core_build_info())
}

/// [`build_report`] for any core.
fn report_lines(
    app_version: &str,
    app_build: &str,
    app_commit: &str,
    info: &CoreBuildInfo,
) -> String {
    let dirty = if info.dirty { " (dirty)" } else { "" };
    let mut lines = vec![
        format!(
            "Sunrise {app_version} ({app_build}), core {}",
            info.core_version
        ),
        format!("Commit {}{dirty}", info.commit),
    ];
    let core_describe = if info.dirty {
        format!("{}-dirty", info.commit)
    } else {
        info.commit.clone()
    };
    let app_commit = app_commit.trim();
    if !app_commit.is_empty() && app_commit != "unknown" && app_commit != core_describe {
        lines.push(format!("App commit {app_commit}"));
    }
    lines.push(format!(
        "Storage v{}, doc schema v{}, wire v{}, envelope v{}, crypto suite v{}",
        info.storage_v,
        info.doc_schema_v,
        info.wire_proto_v,
        info.envelope_format_v,
        info.crypto_suite_v
    ));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(dirty: bool) -> CoreBuildInfo {
        CoreBuildInfo {
            core_version: "0.2.0".into(),
            wire_proto_v: 1,
            envelope_format_v: 2,
            doc_schema_v: 3,
            crypto_suite_v: 4,
            storage_v: 61,
            commit: "abc".into(),
            dirty,
        }
    }

    #[test]
    fn the_report_names_the_build_the_commit_and_the_surfaces() {
        assert_eq!(
            report_lines("0.1.0", "2090", "abc", &info(false)),
            "Sunrise 0.1.0 (2090), core 0.2.0\n\
             Commit abc\n\
             Storage v61, doc schema v3, wire v1, envelope v2, crypto suite v4"
        );
        assert_eq!(
            report_lines("0.1.0", "2090", "abc-dirty", &info(true)),
            "Sunrise 0.1.0 (2090), core 0.2.0\n\
             Commit abc (dirty)\n\
             Storage v61, doc schema v3, wire v1, envelope v2, crypto suite v4"
        );
    }

    /// The app's commit gets a line only when it says something the core's
    /// does not.
    #[test]
    fn an_app_commit_is_named_only_when_it_differs() {
        for same in ["", "unknown", "abc", " abc "] {
            assert!(
                !report_lines("0.1.0", "1", same, &info(false)).contains("App commit"),
                "{same:?}"
            );
        }
        let stale = report_lines("0.1.0", "1", "def", &info(false));
        assert!(stale.contains("\nApp commit def\n"), "{stale}");
        // A dirty core describes itself with the suffix the app's key carries.
        assert!(!report_lines("0.1.0", "1", "abc-dirty", &info(true)).contains("App commit"));
        assert!(report_lines("0.1.0", "1", "abc", &info(true)).contains("App commit abc"));
    }

    #[test]
    fn this_build_reports_its_own_stamp() {
        let report = build_report("9.9.9".into(), "7".into(), String::new());
        assert!(report.starts_with("Sunrise 9.9.9 (7), core "), "{report}");
        assert!(
            report.contains(&format!("Commit {BUILD_COMMIT}")),
            "{report}"
        );
    }

    /// Each field is the constant it names, read from where the protocol
    /// defines it, so a bump there reaches the app without an edit here.
    #[test]
    fn every_field_is_the_constant_it_names() {
        let info = core_build_info();
        assert_eq!(info.wire_proto_v, WIRE_PROTO_V);
        assert_eq!(info.envelope_format_v, ENVELOPE_FORMAT_V);
        assert_eq!(info.doc_schema_v, DOC_SCHEMA_V);
        assert_eq!(info.crypto_suite_v, CRYPTO_SUITE_V);
        assert_eq!(info.storage_v, STORAGE_V);
        assert_eq!(info.commit, BUILD_COMMIT);
        assert_eq!(info.dirty, BUILD_DIRTY);
    }

    /// The describe string is the commit and the flag, so the two never
    /// disagree between the About box and a vault's migration history.
    #[test]
    fn the_describe_string_is_the_commit_and_the_flag() {
        let info = core_build_info();
        assert!(!info.commit.is_empty());
        let expected = if info.dirty {
            format!("{}-dirty", info.commit)
        } else {
            info.commit.clone()
        };
        assert_eq!(BUILD_DESCRIBE, expected);
    }

    /// The core version is the workspace's, read out of the root manifest
    /// rather than restated, so this does not need editing on every bump.
    #[test]
    fn the_core_version_is_the_workspace_version() {
        let manifest = include_str!("../../../Cargo.toml");
        let workspace_version = manifest
            .split("[workspace.package]")
            .nth(1)
            .and_then(|section| {
                section
                    .lines()
                    .take_while(|line| !line.starts_with('['))
                    .find_map(|line| line.strip_prefix("version = \""))
            })
            .and_then(|rest| rest.strip_suffix('"'))
            .expect("[workspace.package] version in the root Cargo.toml");
        assert_eq!(core_build_info().core_version, workspace_version);
    }
}
