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

#[cfg(test)]
mod tests {
    use super::*;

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
