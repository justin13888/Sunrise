//! The one rule every secret file the relay reads is held to: the database
//! key (`[storage] key_file`), the Postgres URL (`postgres_url_file`), the S3
//! key pair (`[blobs] s3_credentials_file`) and the APNs `.p8`
//! (`[push.apns] key_path`).
//!
//! A secret file is acceptable when nobody but its owner can do anything with
//! it (`0600`, `0400`), or when, besides that, its group may read it and do
//! nothing else, and that group is one the relay process is in: its
//! effective gid or one of its supplementary groups. The second form is what
//! a Kubernetes Secret volume mounted with `fsGroup` looks like (`0440` or
//! `0640`, group = the pod's `fsGroup`, which the container's process holds
//! as a supplementary group), so the Helm chart needs no initContainer to
//! `chmod` it. Anything for others, any group write or execute bit, and
//! group-read under a group the process is not in are refused.
//!
//! The decision itself, [`judge`], is pure: it takes the mode, the file's gid
//! and the process's groups, so it is tested without touching a file. The
//! caller follows symlinks (`std::fs::metadata`), which is how a Kubernetes
//! `..data` link resolves to the file it names.

use std::fmt;

/// Why a secret file's permissions are refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    /// The file's permission bits (`mode & 0o777`).
    pub mode: u32,
    /// The bits that make it unacceptable.
    pub wrong: u32,
    /// The file's group, named when group-read is the problem.
    pub foreign_gid: Option<u32>,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts = Vec::new();
        for (bit, what) in [
            (0o004, "others can read it"),
            (0o002, "others can write it"),
            (0o001, "others can execute it"),
            (0o020, "its group can write it"),
            (0o010, "its group can execute it"),
        ] {
            if self.wrong & bit != 0 {
                parts.push(what.to_owned());
            }
        }
        if let Some(gid) = self.foreign_gid {
            parts.push(format!(
                "its group (gid {gid}) can read it and the server is not in that group"
            ));
        }
        f.write_str(&parts.join(", "))
    }
}

/// Decide whether a secret file with permission bits `mode`, owned by group
/// `file_gid`, is acceptable to a process for which `in_group(gid)` says
/// whether it holds `gid` (as its effective or a supplementary group).
///
/// # Errors
/// A [`Refusal`] naming every wrong bit when the file is not acceptable.
pub fn judge(mode: u32, file_gid: u32, in_group: impl Fn(u32) -> bool) -> Result<(), Refusal> {
    let mode = mode & 0o777;
    // Others may have nothing; the group may have read and nothing else.
    let wrong = mode & 0o037;
    let foreign_gid = (mode & 0o040 != 0 && !in_group(file_gid)).then_some(file_gid);
    if wrong == 0 && foreign_gid.is_none() {
        return Ok(());
    }
    Err(Refusal {
        mode,
        wrong: wrong | foreign_gid.map_or(0, |_| 0o040),
        foreign_gid,
    })
}

/// [`judge`] a file's metadata against this process's groups. Pass the
/// metadata `std::fs::metadata` returned, so symlinks are followed.
///
/// # Errors
/// A [`Refusal`] when the file is not acceptable.
#[cfg(unix)]
pub fn check(meta: &std::fs::Metadata) -> Result<(), Refusal> {
    use std::os::unix::fs::MetadataExt as _;
    judge(meta.mode(), meta.gid(), process_in_group)
}

/// Whether this process holds `gid` as its effective group or one of its
/// supplementary groups. A failed group lookup counts as not holding it.
#[cfg(unix)]
fn process_in_group(gid: u32) -> bool {
    use rustix::process::{getegid, getgroups};
    getegid().as_raw() == gid
        || getgroups().is_ok_and(|groups| groups.iter().any(|g| g.as_raw() == gid))
}

#[cfg(test)]
mod tests {
    use super::{judge, Refusal};

    const OURS: u32 = 1000;
    const THEIRS: u32 = 2000;

    fn ours(gid: u32) -> bool {
        gid == OURS
    }

    #[test]
    fn owner_only_is_accepted_whatever_the_group() {
        for mode in [0o600, 0o400, 0o700] {
            assert_eq!(judge(mode, THEIRS, ours), Ok(()), "{mode:o}");
            assert_eq!(judge(mode, OURS, ours), Ok(()), "{mode:o}");
        }
    }

    #[test]
    fn group_read_is_accepted_when_the_group_is_the_processs() {
        assert_eq!(judge(0o640, OURS, ours), Ok(()));
        assert_eq!(judge(0o440, OURS, ours), Ok(()));
        // The file-type bits of `st_mode` are ignored.
        assert_eq!(judge(0o100_640, OURS, ours), Ok(()));
    }

    #[test]
    fn group_read_under_another_group_is_refused() {
        let refusal = judge(0o640, THEIRS, ours).unwrap_err();
        assert_eq!(
            refusal,
            Refusal {
                mode: 0o640,
                wrong: 0o040,
                foreign_gid: Some(THEIRS),
            }
        );
        assert!(refusal.to_string().contains("gid 2000"), "{refusal}");
    }

    #[test]
    fn anything_for_others_is_refused_even_in_the_processs_group() {
        let refusal = judge(0o644, OURS, ours).unwrap_err();
        assert_eq!(refusal.wrong, 0o004);
        assert_eq!(refusal.foreign_gid, None);
        assert_eq!(refusal.to_string(), "others can read it");
        assert_eq!(judge(0o602, OURS, ours).unwrap_err().wrong, 0o002);
        assert_eq!(judge(0o601, OURS, ours).unwrap_err().wrong, 0o001);
    }

    #[test]
    fn group_write_or_execute_is_refused_even_in_the_processs_group() {
        let refusal = judge(0o660, OURS, ours).unwrap_err();
        assert_eq!(refusal.wrong, 0o020);
        assert_eq!(refusal.to_string(), "its group can write it");
        assert_eq!(judge(0o650, OURS, ours).unwrap_err().wrong, 0o010);
    }

    #[test]
    fn every_wrong_bit_is_named() {
        let refusal = judge(0o677, THEIRS, ours).unwrap_err();
        assert_eq!(refusal.wrong, 0o077);
        assert_eq!(
            refusal.to_string(),
            "others can read it, others can write it, others can execute it, its group can \
             write it, its group can execute it, its group (gid 2000) can read it and the \
             server is not in that group"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_file_in_the_processs_own_group_passes_the_real_check() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret");
        std::fs::write(&path, "s").unwrap();
        // A new file's group is the directory's on BSD-derived systems, so
        // set it to the effective gid, which an unprivileged owner may do.
        let egid = rustix::process::getegid().as_raw();
        std::os::unix::fs::chown(&path, None, Some(egid)).unwrap();
        for (mode, ok) in [(0o600, true), (0o640, true), (0o644, false), (0o660, false)] {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            let meta = std::fs::metadata(&path).unwrap();
            assert_eq!(super::check(&meta).is_ok(), ok, "{mode:o}");
        }
        // Followed through a symlink, as a Kubernetes `..data` link is.
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o440)).unwrap();
        assert!(super::check(&std::fs::metadata(&link).unwrap()).is_ok());
    }
}
