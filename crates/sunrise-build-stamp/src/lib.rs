//! Stamps a crate with the git commit it was built from.
//!
//! Called from a `build.rs`, [`emit`] sets three compile-time variables the
//! crate reads with `env!`: [`SHA_ENV`], [`DIRTY_ENV`] and [`DESCRIBE_ENV`].
//! A bug report or a log line that carries them names the exact commit that
//! produced it, which a version number alone cannot: the core train version
//! moves once per release, and a dogfooded build sits between two of them.
//!
//! `SUNRISE_BUILD_COMMIT` overrides git, as it does for `sunrise-server`'s
//! `BUILD_COMMIT`, so a build from a source tarball or a CI job that already
//! knows its commit is stamped without a checkout. With neither, the commit is
//! `unknown`, which is honest.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The full commit hash, or [`UNKNOWN`].
pub const SHA_ENV: &str = "SUNRISE_GIT_SHA";
/// `true` when tracked files differ from the commit, else `false`.
pub const DIRTY_ENV: &str = "SUNRISE_GIT_DIRTY";
/// The hash, with [`DIRTY_SUFFIX`] when dirty.
pub const DESCRIBE_ENV: &str = "SUNRISE_GIT_DESCRIBE";
/// The commit when nothing says what it is.
pub const UNKNOWN: &str = "unknown";
/// What [`Stamp::describe`] appends to a dirty build's hash.
pub const DIRTY_SUFFIX: &str = "-dirty";

/// The build environment's override for the commit.
const COMMIT_OVERRIDE: &str = "SUNRISE_BUILD_COMMIT";
/// The build environment's override for the dirty flag, read only with
/// [`COMMIT_OVERRIDE`].
const DIRTY_OVERRIDE: &str = "SUNRISE_BUILD_DIRTY";

/// What a build was built from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp {
    /// The full commit hash, or [`UNKNOWN`].
    pub commit: String,
    /// Tracked files differed from `commit`.
    pub dirty: bool,
}

impl Stamp {
    /// The commit, with [`DIRTY_SUFFIX`] when dirty: the one string a log
    /// line or a vault's migration history records.
    #[must_use]
    pub fn describe(&self) -> String {
        if self.dirty {
            format!("{}{DIRTY_SUFFIX}", self.commit)
        } else {
            self.commit.clone()
        }
    }
}

/// Resolve the stamp from the build environment and git.
///
/// `env` reads a variable and `git` runs git with the given arguments,
/// returning its trimmed standard output when it succeeded. Both are
/// parameters so the rules are testable without a repository.
///
/// An override that is set but empty counts as unset, as an unset
/// `option_env!` does for the server.
pub fn resolve(
    env: impl Fn(&str) -> Option<String>,
    git: impl Fn(&[&str]) -> Option<String>,
) -> Stamp {
    let set = |name: &str| env(name).filter(|v| !v.trim().is_empty());
    if let Some(commit) = set(COMMIT_OVERRIDE) {
        let dirty = set(DIRTY_OVERRIDE).is_some_and(|v| truthy(&v));
        return Stamp {
            commit: commit.trim().to_owned(),
            dirty,
        };
    }
    let Some(commit) = git(&["rev-parse", "HEAD"]).filter(|sha| is_hash(sha)) else {
        return Stamp {
            commit: UNKNOWN.to_owned(),
            dirty: false,
        };
    };
    // `--no-optional-locks` so the check does not rewrite the index it is
    // watched through, which would rerun this script on every build.
    // Untracked files do not count: one nothing names is not compiled, and
    // naming it edits a tracked file.
    let dirty = git(&[
        "--no-optional-locks",
        "status",
        "--porcelain",
        "--untracked-files=no",
    ])
    .is_some_and(|out| !out.is_empty());
    Stamp { commit, dirty }
}

/// `1`, `true` or `yes`, in any case.
fn truthy(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes"
    )
}

/// A full SHA-1 or SHA-256 object name.
fn is_hash(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Stamp the crate whose `build.rs` calls this.
///
/// Prints the `cargo:` lines that set [`SHA_ENV`], [`DIRTY_ENV`] and
/// [`DESCRIBE_ENV`], and that rerun the script when the commit can have
/// moved: the overrides, `HEAD`, the branch `HEAD` names, `packed-refs` and
/// the index. Without any `rerun-if` line Cargo would rerun it on every edit
/// in the package; with only those it reruns on a checkout, a commit, a
/// `git add` or a `git status` that refreshed the index.
///
/// # Panics
/// When Cargo has not set `CARGO_MANIFEST_DIR`, which it always does for a
/// build script.
// A build script talks to Cargo through standard output; this is that.
#[allow(clippy::print_stdout)]
pub fn emit() {
    let dir = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo sets CARGO_MANIFEST_DIR"),
    );
    let git = |args: &[&str]| run_git(&dir, args);
    let stamp = resolve(|name| std::env::var(name).ok(), git);

    println!("cargo:rerun-if-env-changed={COMMIT_OVERRIDE}");
    println!("cargo:rerun-if-env-changed={DIRTY_OVERRIDE}");
    // Cargo reruns a script whose watched path does not exist on every build,
    // so only the files that are there are watched.
    let mut watched = vec![PathBuf::from("build.rs")];
    if std::env::var_os(COMMIT_OVERRIDE).is_none() {
        let mut names = vec![
            "HEAD".to_owned(),
            "index".to_owned(),
            "packed-refs".to_owned(),
        ];
        if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
            names.push(branch);
        }
        for name in names {
            if let Some(path) = git(&["rev-parse", "--git-path", &name]) {
                let path = dir.join(path);
                if path.exists() {
                    watched.push(path);
                }
            }
        }
    }
    for path in watched {
        println!("cargo:rerun-if-changed={}", path.display());
    }

    println!("cargo:rustc-env={SHA_ENV}={}", stamp.commit);
    println!("cargo:rustc-env={DIRTY_ENV}={}", stamp.dirty);
    println!("cargo:rustc-env={DESCRIBE_ENV}={}", stamp.describe());
}

/// Run git in `dir`, returning its trimmed standard output when it exited 0.
/// No git on `PATH`, or no repository, is `None`.
fn run_git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8(out.stdout).ok()?.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

    fn no_env(_: &str) -> Option<String> {
        None
    }

    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    /// A repository at `SHA` whose `status` prints `status`.
    fn repo(status: &'static str) -> impl Fn(&[&str]) -> Option<String> {
        move |args| match args {
            ["rev-parse", "HEAD"] => Some(SHA.to_owned()),
            [.., "status", _, _] => Some(status.to_owned()),
            _ => None,
        }
    }

    #[test]
    fn a_clean_checkout_is_its_commit() {
        let stamp = resolve(no_env, repo(""));
        assert_eq!(
            stamp,
            Stamp {
                commit: SHA.to_owned(),
                dirty: false
            }
        );
        assert_eq!(stamp.describe(), SHA);
    }

    #[test]
    fn a_modified_tracked_file_makes_it_dirty() {
        let stamp = resolve(no_env, repo(" M crates/x/src/lib.rs"));
        assert!(stamp.dirty);
        assert_eq!(stamp.describe(), format!("{SHA}-dirty"));
    }

    #[test]
    fn no_repository_is_unknown_and_clean() {
        let stamp = resolve(no_env, |_| None);
        assert_eq!(stamp.commit, UNKNOWN);
        assert!(!stamp.dirty);
        assert_eq!(stamp.describe(), UNKNOWN);
    }

    #[test]
    fn output_that_is_not_a_hash_is_unknown() {
        let stamp = resolve(no_env, |args| match args {
            ["rev-parse", "HEAD"] => Some("HEAD".to_owned()),
            _ => Some(" M x".to_owned()),
        });
        assert_eq!(stamp.commit, UNKNOWN);
        assert!(!stamp.dirty, "no commit, so nothing to differ from");
    }

    #[test]
    fn the_override_wins_and_skips_git() {
        let stamp = resolve(env_of(&[("SUNRISE_BUILD_COMMIT", " abc123 ")]), |_| {
            panic!("git must not run under an override")
        });
        assert_eq!(
            stamp,
            Stamp {
                commit: "abc123".to_owned(),
                dirty: false
            }
        );
    }

    #[test]
    fn the_dirty_override_reads_only_beside_the_commit_override() {
        let both = env_of(&[
            ("SUNRISE_BUILD_COMMIT", "abc123"),
            ("SUNRISE_BUILD_DIRTY", "1"),
        ]);
        assert!(resolve(both, |_| None).dirty);
        let alone = env_of(&[("SUNRISE_BUILD_DIRTY", "1")]);
        assert!(!resolve(alone, repo("")).dirty);
    }

    #[test]
    fn an_empty_override_is_unset() {
        let stamp = resolve(env_of(&[("SUNRISE_BUILD_COMMIT", "")]), repo(""));
        assert_eq!(stamp.commit, SHA);
    }

    #[test]
    fn truthy_values() {
        for yes in ["1", "true", "TRUE", " yes "] {
            assert!(truthy(yes), "{yes:?}");
        }
        for no in ["0", "false", "", "no"] {
            assert!(!truthy(no), "{no:?}");
        }
    }

    #[test]
    fn hashes_are_forty_or_sixty_four_hex_digits() {
        assert!(is_hash(SHA));
        assert!(is_hash(&"a".repeat(64)));
        assert!(!is_hash(&SHA[..39]));
        assert!(!is_hash(&format!("{}g", &SHA[..39])));
    }
}
