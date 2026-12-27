//! A file on disk as an attachment, and an attachment as a file on disk.
//!
//! What a client's Attach and Open do, in both directions, without the file
//! ever being whole in memory: the core reads and writes a chunk at a time
//! ([`Core::attach_from`], [`Core::write_attachment_to`]) and this opens and
//! names the files. The paths are the caller's. The files are read and written
//! on the thread that polls these, so a client with a main thread calls them
//! off it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sunrise_core::{AttachError, AttachPreview, Core, NewAttachment};
use sunrise_domain::Attachment;
use sunrise_id::EntityRef;

/// Attach the file at `path` to `parent`, as `filename`, or under its own name
/// when that is `None`.
///
/// Whole or not at all: a file that changes while it is read is refused
/// ([`AttachError::Changed`]) and leaves nothing.
///
/// # Errors
/// [`AttachError::File`] when it cannot be opened or read, and otherwise
/// [`Core::attach_from`]'s.
pub async fn attach_path(
    core: &Core,
    parent: EntityRef,
    path: &Path,
    filename: Option<String>,
    mime_type: String,
    preview: AttachPreview,
) -> Result<Attachment, AttachError> {
    let mut file = std::fs::File::open(path).map_err(AttachError::File)?;
    let meta = file.metadata().map_err(AttachError::File)?;
    if !meta.is_file() {
        return Err(AttachError::File(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        )));
    }
    let filename = filename.unwrap_or_else(|| {
        path.file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    });
    let new = NewAttachment {
        parent,
        filename,
        mime_type,
        size_bytes: meta.len(),
        preview,
    };
    core.attach_from(new, &mut file).await
}

/// Write attachment `id` to `path` and return its size.
///
/// The bytes go to a file beside it that takes its name once every one of them
/// has been checked, so `path` never holds part of an attachment, and what was
/// there before stays when this fails. Every call has a file of its own, so
/// two saves to one `path` at once each write the whole attachment.
///
/// # Errors
/// [`Core::write_attachment_to`]'s, with [`AttachError::File`] for `path`.
pub async fn save_to_path(core: &Core, id: EntityRef, path: &Path) -> Result<u64, AttachError> {
    let mut partial = Partial::beside(path);
    let mut file = std::fs::File::create(&partial.path).map_err(AttachError::File)?;
    let written = core.write_attachment_to(id, &mut file).await?;
    drop(file);
    std::fs::rename(&partial.path, path).map_err(AttachError::File)?;
    partial.kept = true;
    Ok(written)
}

/// A file being written, deleted unless it is kept.
struct Partial {
    path: PathBuf,
    kept: bool,
}

impl Partial {
    fn beside(path: &Path) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // Shortened, since the name it is for may already be as long as the
        // filesystem allows.
        let name: String = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .chars()
            .take(40)
            .collect();
        Self {
            path: path.with_file_name(format!(
                ".{name}.{}-{}.partial",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            )),
            kept: false,
        }
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        if !self.kept {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}
