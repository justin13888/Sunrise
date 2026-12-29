//! The commit this binary was built from, as `build.rs` stamped it
//! (`crates/sunrise-build-stamp`).

/// The full commit hash, or `unknown` for a build with no git checkout and no
/// `SUNRISE_BUILD_COMMIT`.
pub const COMMIT: &str = env!("SUNRISE_GIT_SHA");

/// Tracked files differed from [`COMMIT`] when it was built.
pub const DIRTY: bool = matches!(env!("SUNRISE_GIT_DIRTY").as_bytes(), b"true");

/// [`COMMIT`], with `-dirty` when [`DIRTY`]: what a vault's migration history
/// records for this build.
pub const DESCRIBE: &str = env!("SUNRISE_GIT_DESCRIBE");

/// What `sunrise --version` prints: the core train version, the commit and
/// whether it was dirty, and the vault schema this binary reads and writes.
///
/// Untranslated, like the rest of a bug report: a reader matches it against
/// a commit and a migration, not a sentence.
#[must_use]
pub fn version_text() -> String {
    version_lines(
        env!("CARGO_PKG_VERSION"),
        COMMIT,
        DIRTY,
        sunrise_cbor::version::STORAGE_V,
    )
}

/// [`version_text`] for any build.
fn version_lines(version: &str, commit: &str, dirty: bool, storage_v: u16) -> String {
    let dirty = if dirty { " (dirty)" } else { "" };
    // i18n-exempt: read by a script and pasted into a bug report
    format!("sunrise {version}\ncommit {commit}{dirty}\nstorage_v {storage_v}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_names_the_commit_its_flag_and_the_schema() {
        assert_eq!(
            version_lines("1.2.3", "abc", false, 60),
            "sunrise 1.2.3\ncommit abc\nstorage_v 60\n"
        );
        assert_eq!(
            version_lines("1.2.3", "abc", true, 60),
            "sunrise 1.2.3\ncommit abc (dirty)\nstorage_v 60\n"
        );
    }

    #[test]
    fn this_build_reports_its_own_stamp() {
        let text = version_text();
        assert!(text.starts_with(&format!("sunrise {}\n", env!("CARGO_PKG_VERSION"))));
        assert!(text.contains(&format!("commit {COMMIT}")));
        assert_eq!(text.contains("(dirty)"), DIRTY);
        assert!(text.ends_with(&format!("storage_v {}\n", sunrise_cbor::version::STORAGE_V)));
    }

    #[test]
    fn describe_is_the_commit_and_the_dirty_flag() {
        let expected = if DIRTY {
            format!("{COMMIT}-dirty")
        } else {
            COMMIT.to_owned()
        };
        assert_eq!(DESCRIBE, expected);
        assert!(!COMMIT.is_empty());
    }
}
