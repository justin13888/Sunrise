//! [`FsBlobs`]: the blob tree under `[storage] blob_root`, and the only code in
//! the relay that builds a path inside it.
//!
//! ```text
//! <root>/pending/<account_h>/up_<upload>/blobs/<xx>/<upload>/<idx>.bin
//! <root>/pending/<account_h>/up_<upload>/opened
//! <root>/committed/<account_h>/blobs/<xx>/<blob>/<idx>.bin
//! <root>/committed/<account_h>/manifests/<blob>
//! ```
//!
//! Every name is lowercase hex of bytes the relay derived — the account's
//! BLAKE3 hash, a parsed upload id, a content address — so no path is ever
//! built from a string a client spelled, and none reveals an account id to
//! anyone reading the disk. Chunks are written to a temporary and renamed into
//! place whole by [`sunrise_private_file::BlobStore`].

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sunrise_private_file::BlobStore;

use super::{
    AccountKey, AccountTree, Area, BackupTotals, BlobError, BlobUsage, CommittedManifest,
    DiskSpace, Manifest, StaleUpload,
};

mod backend;

/// Where uploads wait between `init` and `finalize`.
const PENDING: &str = "pending";

/// Where finalized blobs live.
const COMMITTED: &str = "committed";

/// How [`FsBlobs::disk_space`](super::BlobBackend::disk_space) reads the filesystem
/// under a path.
type ReadDiskSpace = fn(&Path) -> std::io::Result<Option<DiskSpace>>;

/// The file in an upload's directory holding when `init` opened it, in ms
/// since the epoch, as decimal text.
const OPENED: &str = "opened";

/// The blob tree rooted at one directory.
#[derive(Debug, Clone)]
pub struct FsBlobs {
    tree: Tree,
}

/// What [`FsBlobs`] does to its directory, one blocking call at a time.
#[derive(Debug, Clone)]
struct Tree {
    root: PathBuf,
    /// [`statvfs_of`] outside tests; a test reports a fixed reading instead
    /// of filling a disk.
    read_disk_space: ReadDiskSpace,
}

impl FsBlobs {
    /// The environment variable a debug build reads in [`FsBlobs::new`]: set
    /// to `1`, every free-space reading is 100 of 100 blocks available instead
    /// of the host filesystem's, so a test that drives the built binary passes however
    /// full the development disk is. A release build never reads it.
    pub const DEBUG_AMPLE_DISK_ENV: &'static str = "SUNRISE_DEBUG_AMPLE_DISK";

    /// The tree under `root`, which is created on first write.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        #[cfg(debug_assertions)]
        let read_disk_space =
            debug_read_disk_space(std::env::var_os(Self::DEBUG_AMPLE_DISK_ENV).as_deref());
        #[cfg(not(debug_assertions))]
        let read_disk_space: ReadDiskSpace = statvfs_of;
        Self {
            tree: Tree {
                root: root.into(),
                read_disk_space,
            },
        }
    }

    /// The same tree, its free space read by `read` rather than `statvfs`.
    #[cfg(test)]
    pub(crate) fn with_disk_space(mut self, read: ReadDiskSpace) -> Self {
        self.tree.read_disk_space = read;
        self
    }

    /// The root directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.tree.root
    }

    /// One account's directory in one area: `<root>/<area>/<account_h hex>`.
    #[must_use]
    pub fn account_dir(&self, area: Area, account: AccountKey) -> PathBuf {
        self.tree.account_dir(area, account)
    }
}

impl Tree {
    fn account_dir(&self, area: Area, account: AccountKey) -> PathBuf {
        self.root.join(area_name(area)).join(hex::encode(account))
    }

    /// Where one upload's chunks live, under that account's pending root.
    ///
    /// One directory per upload keeps a discard from touching any other
    /// in-flight upload of the same account. Named from the parsed bytes,
    /// re-encoded, so `up_AB…` and `up_ab…` can never be two directories.
    fn upload_dir(&self, account: AccountKey, upload: [u8; 16]) -> PathBuf {
        self.account_dir(Area::Pending, account)
            .join(format!("up_{}", hex::encode(upload)))
    }

    fn pending(&self, account: AccountKey, upload: [u8; 16]) -> Result<BlobStore, BlobError> {
        BlobStore::new(&self.upload_dir(account, upload)).map_err(unavailable)
    }

    fn committed(&self, account: AccountKey) -> Result<BlobStore, BlobError> {
        BlobStore::new(&self.account_dir(Area::Committed, account)).map_err(unavailable)
    }

    fn manifest_path(&self, account: AccountKey, blob: [u8; 16]) -> PathBuf {
        self.account_dir(Area::Committed, account)
            .join("manifests")
            .join(hex::encode(blob))
    }
}

const fn area_name(area: Area) -> &'static str {
    match area {
        Area::Pending => PENDING,
        Area::Committed => COMMITTED,
    }
}

fn unavailable(e: impl std::fmt::Display) -> BlobError {
    BlobError::Unavailable(e.to_string())
}

/// `remove_dir_all`, with an absent target not an error.
fn remove_if_present(target: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(target) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Remove one account tree, its `manifests/` directory first.
///
/// `remove_dir_all` alone removes entries in whatever order the directory
/// lists them, so chunks could go while their manifests remain. Removing the
/// manifests first keeps the order blob collection keeps, which an online
/// backup relies on: a manifest it copies names chunks it copied too. An absent
/// tree is not an error, so an interrupted removal finishes later.
fn remove_account_tree(dir: &Path) -> std::io::Result<()> {
    remove_if_present(&dir.join("manifests"))?;
    remove_if_present(dir)
}

/// Every operation, blocking: [`backend`] is what runs them off the relay's
/// async workers.
impl Tree {
    fn open_upload(
        &self,
        account: AccountKey,
        upload: [u8; 16],
        opened_at_ms: u64,
    ) -> Result<(), BlobError> {
        self.pending(account, upload)?;
        std::fs::write(
            self.upload_dir(account, upload).join(OPENED),
            opened_at_ms.to_string(),
        )?;
        Ok(())
    }

    /// A marker that is absent or does not parse is no reading rather than an
    /// error: the duration is a measurement, and a finalize must not fail
    /// over it.
    fn upload_opened_at(
        &self,
        account: AccountKey,
        upload: [u8; 16],
    ) -> Result<Option<u64>, BlobError> {
        match std::fs::read_to_string(self.upload_dir(account, upload).join(OPENED)) {
            Ok(raw) => Ok(raw.trim().parse().ok()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn put_pending(
        &self,
        account: AccountKey,
        upload: [u8; 16],
        idx: u32,
        bytes: &[u8],
    ) -> Result<(), BlobError> {
        // `pending()` would create the directory, so the refusal is decided
        // before it: `open_upload` is the only thing that makes one. A
        // discard racing this check can still leave a directory behind,
        // which holds no `opened` marker and is swept like any abandoned
        // upload.
        if !self.upload_dir(account, upload).is_dir() {
            return Err(BlobError::UploadNotOpen);
        }
        self.pending(account, upload)?
            .put_chunk(&upload, idx, bytes)
            .map_err(unavailable)
    }

    fn get_pending(
        &self,
        account: AccountKey,
        upload: [u8; 16],
        idx: u32,
    ) -> Result<Option<Vec<u8>>, BlobError> {
        // A read of an upload that was never opened finds nothing, and
        // creates no directory for the sweep to find later.
        if !self.upload_dir(account, upload).is_dir() {
            return Ok(None);
        }
        self.pending(account, upload)?
            .get_chunk(&upload, idx)
            .map_err(unavailable)
    }

    fn pending_chunks(
        &self,
        account: AccountKey,
        upload: [u8; 16],
    ) -> Result<Option<Vec<u32>>, BlobError> {
        if !self.upload_dir(account, upload).is_dir() {
            return Ok(None);
        }
        self.pending(account, upload)?
            .held_chunks(&upload)
            .map(Some)
            .map_err(unavailable)
    }

    fn discard_upload(&self, account: AccountKey, upload: [u8; 16]) -> Result<(), BlobError> {
        Ok(remove_if_present(&self.upload_dir(account, upload))?)
    }

    fn put_committed(
        &self,
        account: AccountKey,
        blob: [u8; 16],
        idx: u32,
        bytes: &[u8],
    ) -> Result<(), BlobError> {
        self.committed(account)?
            .put_chunk(&blob, idx, bytes)
            .map_err(unavailable)
    }

    /// `"<chunk_count> <size_bytes>"`.
    fn write_manifest(
        &self,
        account: AccountKey,
        blob: [u8; 16],
        manifest: Manifest,
    ) -> Result<(), BlobError> {
        let path = self.manifest_path(account, blob);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(
            &path,
            format!("{} {}", manifest.chunk_count, manifest.size_bytes),
        )?;
        Ok(())
    }

    fn manifest(&self, account: AccountKey, blob: [u8; 16]) -> Result<Option<Manifest>, BlobError> {
        let raw = match std::fs::read_to_string(self.manifest_path(account, blob)) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let mut parts = raw.split_whitespace();
        let mut field = |name: &str| {
            parts
                .next()
                .ok_or_else(|| BlobError::Corrupt(format!("no {name}")))
        };
        let chunk_count = field("chunk count")?
            .parse()
            .map_err(|_| BlobError::Corrupt("chunk count is not a number".to_owned()))?;
        let size_bytes = field("size")?
            .parse()
            .map_err(|_| BlobError::Corrupt("size is not a number".to_owned()))?;
        Ok(Some(Manifest {
            chunk_count,
            size_bytes,
        }))
    }

    fn has_all(
        &self,
        account: AccountKey,
        blob: [u8; 16],
        chunk_count: u32,
    ) -> Result<bool, BlobError> {
        self.committed(account)?
            .has_all(&blob, chunk_count)
            .map_err(unavailable)
    }

    fn get_committed(
        &self,
        account: AccountKey,
        blob: [u8; 16],
        idx: u32,
    ) -> Result<Option<Vec<u8>>, BlobError> {
        self.committed(account)?
            .get_chunk(&blob, idx)
            .map_err(unavailable)
    }

    fn delete_committed(&self, account: AccountKey, blob: [u8; 16]) -> Result<(), BlobError> {
        match std::fs::remove_file(self.manifest_path(account, blob)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        self.committed(account)?
            .delete_all(&blob)
            .map_err(unavailable)
    }

    fn erase_account(&self, account: AccountKey) -> Result<(), BlobError> {
        for area in [Area::Pending, Area::Committed] {
            remove_account_tree(&self.account_dir(area, account))?;
        }
        Ok(())
    }

    fn stale_uploads(&self, now_ms: u64, ttl_ms: u64) -> Vec<StaleUpload> {
        stale_children(&self.root.join(PENDING), now_ms, ttl_ms, 2)
            .into_iter()
            .filter_map(|dir| {
                dir.strip_prefix(&self.root)
                    .ok()
                    .and_then(Path::to_str)
                    .map(|rel| StaleUpload(rel.to_owned()))
            })
            .collect()
    }

    fn remove_upload(&self, upload: &StaleUpload) -> Result<(), BlobError> {
        // Only ever a name `stale_uploads` produced, two levels under
        // `pending/`; refusing anything else keeps a forged one from reaching
        // outside the tree.
        let rel = Path::new(&upload.0);
        let inside = rel.starts_with(PENDING)
            && rel.components().count() == 3
            && rel
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)));
        if !inside {
            return Err(BlobError::Unavailable(format!(
                "{} is not a pending upload",
                upload.0
            )));
        }
        Ok(std::fs::remove_dir_all(self.root.join(rel))?)
    }

    fn stale_account_trees(&self, now_ms: u64, ttl_ms: u64) -> Vec<AccountTree> {
        let mut out = Vec::new();
        for area in [Area::Pending, Area::Committed] {
            for dir in stale_children(&self.root.join(area_name(area)), now_ms, ttl_ms, 1) {
                let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                let mut account = [0u8; 16];
                // Only a name this backend could have written: 32 lowercase
                // hex characters.
                if name.len() != 32 || !name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                {
                    continue;
                }
                if hex::decode_to_slice(name, &mut account).is_ok() {
                    out.push(AccountTree { area, account });
                }
            }
        }
        out
    }

    fn remove_account_tree(&self, tree: AccountTree) -> Result<(), BlobError> {
        Ok(remove_account_tree(
            &self.account_dir(tree.area, tree.account),
        )?)
    }

    /// Only names this backend could have written: an account directory and
    /// a manifest file that are each 32 lowercase hex characters.
    fn committed_manifests(&self) -> Result<Vec<CommittedManifest>, BlobError> {
        let mut out = Vec::new();
        let Ok(accounts) = std::fs::read_dir(self.root.join(COMMITTED)) else {
            return Ok(out);
        };
        for entry in accounts {
            let entry = entry?;
            let Some(account) = hex16(&entry.file_name()) else {
                continue;
            };
            let Ok(manifests) = std::fs::read_dir(entry.path().join("manifests")) else {
                continue;
            };
            for m in manifests {
                let Some(blob) = hex16(&m?.file_name()) else {
                    continue;
                };
                if let Ok(Some(manifest)) = self.manifest(account, blob) {
                    out.push(CommittedManifest {
                        account,
                        blob,
                        manifest,
                    });
                }
            }
        }
        Ok(out)
    }

    fn usage(&self) -> BlobUsage {
        let (blob_files, blob_bytes) = tree_size(&self.root.join(COMMITTED));
        let pending_uploads = std::fs::read_dir(self.root.join(PENDING))
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter_map(|account| std::fs::read_dir(account.path()).ok())
            .map(|uploads| uploads.filter_map(Result::ok).count() as u64)
            .sum::<u64>();
        BlobUsage {
            blob_files,
            blob_bytes,
            pending_uploads,
        }
    }

    /// Creating the root first is deliberate: the blob routes create it on
    /// first use, so a fresh data directory without one is ready, and a root
    /// that cannot be created is exactly the condition a blob upload would
    /// fail on. The probe's name is unique per call, so two concurrent probes
    /// never remove each other's file and a crash mid-probe leaves a name
    /// nothing else uses.
    fn probe(&self) -> Result<(), BlobError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        std::fs::create_dir_all(&self.root)?;
        let path = self.root.join(format!(
            ".ready-probe-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let written = write_read_back(&path, b"ok");
        let removed = std::fs::remove_file(&path);
        written.and(removed)?;
        Ok(())
    }

    /// Read at the root, or at its nearest existing ancestor before the
    /// first write has created it: the filesystem it will be created on is
    /// the one it will fill.
    fn disk_space(&self) -> Result<Option<DiskSpace>, BlobError> {
        let Some(existing) = self.root.ancestors().find(|p| p.exists()) else {
            return Ok(None);
        };
        Ok((self.read_disk_space)(existing)?)
    }

    /// The tree's files, then its manifests.
    ///
    /// 1. The manifests present are listed first. A manifest is written only
    ///    after every chunk of its blob, and a finalized blob's chunks never
    ///    change, so each listed blob is complete at this moment.
    /// 2. Every other file is copied: chunks are renamed into place whole, and
    ///    temporaries are skipped.
    /// 3. The listed manifests are copied last, each one only if it still
    ///    exists. Every removal takes a manifest before its chunks, so a blob
    ///    removed during step 2 is left without one.
    fn backup_to(&self, dest: &Path) -> Result<BackupTotals, BlobError> {
        let manifests = manifests_under(&self.root)?;
        let (mut files, mut bytes) = copy_tree(&self.root, dest)?;
        for manifest in manifests {
            let Ok(rel) = manifest.strip_prefix(&self.root) else {
                continue;
            };
            let target = dest.join(rel);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            match std::fs::copy(&manifest, &target) {
                Ok(n) => {
                    files += 1;
                    bytes += n;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(BackupTotals { files, bytes })
    }
}

/// The filesystem holding `path`, through `statvfs`.
#[cfg(unix)]
fn statvfs_of(path: &Path) -> std::io::Result<Option<DiskSpace>> {
    let vfs = rustix::fs::statvfs(path)?;
    Ok(Some(DiskSpace {
        available: vfs.f_bavail,
        total: vfs.f_blocks,
    }))
}

/// No `statvfs` to call: no reading, so the readiness check passes.
#[cfg(not(unix))]
fn statvfs_of(_: &Path) -> std::io::Result<Option<DiskSpace>> {
    Ok(None)
}

/// How a debug build reads free space, given the value of
/// [`FsBlobs::DEBUG_AMPLE_DISK_ENV`]: [`ample_disk`] for exactly `1`, and
/// [`statvfs_of`] for anything else or nothing.
#[cfg(debug_assertions)]
fn debug_read_disk_space(flag: Option<&std::ffi::OsStr>) -> ReadDiskSpace {
    if flag.is_some_and(|v| v == "1") {
        ample_disk
    } else {
        statvfs_of
    }
}

/// A filesystem with every block available: what a debug build reports under
/// [`FsBlobs::DEBUG_AMPLE_DISK_ENV`]. Still a reading, so `doctor` and the
/// readiness probe run their free-space check on it rather than skipping it.
#[cfg(debug_assertions)]
#[allow(clippy::unnecessary_wraps)] // The shape of `ReadDiskSpace`.
fn ample_disk(_: &Path) -> std::io::Result<Option<DiskSpace>> {
    Ok(Some(DiskSpace {
        available: 100,
        total: 100,
    }))
}

/// The 16 bytes a 32-character lowercase-hex name spells, or `None` for any
/// other name.
fn hex16(name: &std::ffi::OsStr) -> Option<[u8; 16]> {
    let name = name.to_str()?;
    if name.len() != 32 || !name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let mut out = [0u8; 16];
    hex::decode_to_slice(name, &mut out).ok()?;
    Some(out)
}

/// Write `data` to `path`, fsync, read it back and compare.
fn write_read_back(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    {
        let mut f = std::fs::File::create(path)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    if std::fs::read(path)? != data {
        return Err(std::io::Error::other(
            "read back differs from what was written",
        ));
    }
    Ok(())
}

/// Directories `depth` levels below `root` whose newest modification anywhere
/// inside is older than `ttl_ms` before `now_ms`.
///
/// The newest time anywhere in the tree, not the directory's own: writing a
/// chunk into an existing directory does not always move the directory's
/// mtime, and an upload with a chunk written a minute ago is not abandoned.
fn stale_children(root: &Path, now_ms: u64, ttl_ms: u64, depth: u32) -> Vec<PathBuf> {
    let mut level = vec![root.to_path_buf()];
    for _ in 0..depth {
        level = level
            .iter()
            .filter_map(|d| std::fs::read_dir(d).ok())
            .flat_map(|rd| rd.filter_map(Result::ok).map(|e| e.path()))
            .filter(|p| p.is_dir())
            .collect();
    }
    level
        .into_iter()
        .filter(|d| newest_mtime_ms(d).is_some_and(|t| now_ms.saturating_sub(t) > ttl_ms))
        .collect()
}

/// The newest modification time of `path` and everything under it, in ms
/// since the epoch.
fn newest_mtime_ms(path: &Path) -> Option<u64> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let own = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))?;
    if !meta.is_dir() {
        return Some(own);
    }
    let children = std::fs::read_dir(path).ok()?;
    Some(
        children
            .filter_map(Result::ok)
            .filter_map(|e| newest_mtime_ms(&e.path()))
            .fold(own, u64::max),
    )
}

/// Files and bytes under `root`, recursively. Absent is empty.
fn tree_size(root: &Path) -> (u64, u64) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return (0, 0);
    };
    entries
        .filter_map(Result::ok)
        .fold((0, 0), |(files, bytes), e| match e.metadata() {
            Ok(m) if m.is_dir() => {
                let (f, b) = tree_size(&e.path());
                (files + f, bytes + b)
            }
            Ok(m) => (files + 1, bytes + m.len()),
            Err(_) => (files, bytes),
        })
}

/// Whether `dir` is a blob manifest directory: `committed/<acct_h>/manifests`.
fn is_manifest_dir(dir: &Path) -> bool {
    dir.file_name().is_some_and(|n| n == "manifests")
}

/// Every file in a manifest directory under `root`.
fn manifests_under(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_dir() {
            continue;
        }
        if is_manifest_dir(&path) {
            for m in std::fs::read_dir(&path)? {
                let m = m?;
                if m.file_type()?.is_file() && !m.file_name().to_string_lossy().ends_with(".tmp") {
                    out.push(m.path());
                }
            }
        } else {
            out.extend(manifests_under(&path)?);
        }
    }
    Ok(out)
}

/// Copy `from` to `to`, skipping temporaries and manifest directories, which
/// [`FsBlobs::backup_to`] copies last.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<(u64, u64)> {
    std::fs::create_dir_all(to)?;
    let Ok(entries) = std::fs::read_dir(from) else {
        return Ok((0, 0));
    };
    let (mut files, mut bytes) = (0, 0);
    for entry in entries {
        let entry = entry?;
        let target: PathBuf = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if is_manifest_dir(&entry.path()) {
                continue;
            }
            let (f, b) = copy_tree(&entry.path(), &target)?;
            files += f;
            bytes += b;
        } else if kind.is_file() && !entry.file_name().to_string_lossy().ends_with(".tmp") {
            // A file removed between the listing and the copy — a blob
            // collected, an upload swept — is not part of the backup.
            match std::fs::copy(entry.path(), &target) {
                Ok(n) => {
                    bytes += n;
                    files += 1;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok((files, bytes))
}

#[cfg(test)]
mod tests {
    use super::{Area, FsBlobs};

    /// Only `1` swaps the host's reading for an ample one; unset, empty, or
    /// any other value leaves `statvfs` in place, so a stray setting cannot
    /// hide a full disk.
    #[cfg(debug_assertions)]
    #[test]
    fn only_a_debug_flag_of_1_reports_ample_disk() {
        use super::{debug_read_disk_space, DiskSpace};
        use std::ffi::OsStr;
        use std::path::Path;

        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let ample = Some(DiskSpace {
            available: 100,
            total: 100,
        });
        assert_eq!(
            debug_read_disk_space(Some(OsStr::new("1")))(root).unwrap(),
            ample
        );
        // Compared on `total`: the host's free blocks move between two
        // reads, its size does not.
        let host_total = super::statvfs_of(root).unwrap().map(|d| d.total);
        for flag in [None, Some(""), Some("0"), Some("true"), Some("yes")] {
            let read = debug_read_disk_space(flag.map(OsStr::new));
            assert_eq!(
                read(root).unwrap().map(|d| d.total),
                host_total,
                "{flag:?} must read the host"
            );
        }
    }

    /// An upload's directory is decided by its bytes, never by how they were
    /// spelled.
    ///
    /// `pending_store` used to join the raw URL segment. `parse_hex16` decodes
    /// case-insensitively, so `up_AB…` and `up_ab…` are the same sixteen bytes
    /// and used to become two directories: chunks PUT under one spelling were
    /// invisible to a `finalize` using the other, and the abandoned one was
    /// never swept.
    ///
    /// **Asserted on the constructed path, not on the filesystem.** The split
    /// only happens where directory names are case-*sensitive*, which is
    /// production (Linux) and is not macOS, whose APFS volumes fold case by
    /// default. A test that wrote a chunk under each spelling and looked for
    /// two directories would therefore have passed on a laptop while the
    /// defect was live on the relay. Comparing the `PathBuf` is the same
    /// question asked where the answer does not depend on the host.
    #[test]
    fn an_uploads_directory_is_named_by_its_bytes_and_not_by_their_spelling() {
        let blobs = FsBlobs::new("/blobs");
        let account = [0xac; 16];
        let root = blobs.account_dir(Area::Pending, account);
        let mut upper = [0u8; 16];
        let mut lower = [0u8; 16];
        hex::decode_to_slice("AB".repeat(16), &mut upper).unwrap();
        hex::decode_to_slice("ab".repeat(16), &mut lower).unwrap();
        assert_eq!(upper, lower, "the premise: one upload, two spellings");

        assert_eq!(
            blobs.tree.upload_dir(account, upper),
            blobs.tree.upload_dir(account, lower),
            "two spellings of one upload must not become two directories"
        );
        assert_eq!(
            blobs.tree.upload_dir(account, upper),
            root.join(format!("up_{}", "ab".repeat(16))),
            "and the one they share is the canonical lowercase spelling"
        );
    }
}
