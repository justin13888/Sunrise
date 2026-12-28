//! Attachment bytes across the seam: attaching a file, reading it back,
//! downloading it, and the cache that holds it.
//!
//! The metadata rows cross as [`crate::dto::AttachmentItem`] through the
//! ordinary query path. What is here is the byte path, which needs a vault
//! method per step because each step can wait on a blob store or a relay.

use std::path::PathBuf;
use std::sync::Arc;

use sunrise_core::{
    AttachError, AttachmentFetchState, NetworkClass, TransferDirection, UploadHold,
};
use sunrise_id::EntityRef;

use crate::{dto, BindingError, SunriseCore};

/// See [`sunrise_core::AttachmentFetchState`].
///
/// Declared remotely rather than mirrored so that a new state upstream fails
/// this crate's build instead of becoming a value the app cannot name.
#[uniffi::remote(Enum)]
pub enum AttachmentFetchState {
    Idle,
    Requested,
    Partial,
}

/// See [`sunrise_core::NetworkClass`].
#[uniffi::remote(Enum)]
pub enum NetworkClass {
    Unmetered,
    Cellular,
    Constrained,
}

/// See [`sunrise_core::TransferDirection`].
#[uniffi::remote(Enum)]
pub enum TransferDirection {
    Upload,
    Download,
}

/// See [`sunrise_core::UploadHold`].
#[uniffi::remote(Enum)]
pub enum UploadHold {
    RelayLimit,
    Refused,
}

impl From<sunrise_core::AttachError> for BindingError {
    fn from(e: sunrise_core::AttachError) -> Self {
        match e {
            sunrise_core::AttachError::BytesNotHere { id } => {
                Self::AttachmentNotHere { id: id.to_str() }
            }
            sunrise_core::AttachError::FetchCancelled { id } => {
                Self::AttachmentDownloadCancelled { id: id.to_str() }
            }
            sunrise_core::AttachError::Erased { id } => Self::AttachmentErased { id: id.to_str() },
            sunrise_core::AttachError::AbsentOnRelay { id } => {
                Self::AttachmentAbsent { id: id.to_str() }
            }
            other => Self::Attachment(other.to_string()),
        }
    }
}

impl SunriseCore {
    /// Run `work`, which reads or writes a file, on the seam's own runtime:
    /// the thread that awaits the call may be the app's main one.
    async fn off_the_caller<T, F>(&self, work: F) -> Result<T, BindingError>
    where
        T: Send + 'static,
        F: std::future::Future<Output = Result<T, AttachError>> + Send + 'static,
    {
        self.rt
            .spawn(work)
            .await
            .map_err(|e| BindingError::Attachment(e.to_string()))?
            .map_err(BindingError::from)
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl SunriseCore {
    /// Attach the file at `path` to a task: seal it, store it, record the
    /// metadata, and return the row that describes it.
    ///
    /// The one call for a file, whatever its size: it is read a chunk at a
    /// time, on the seam's own runtime. Whole or not at all, so a failure
    /// leaves nothing to clean up. One call per file; several may run at once.
    ///
    /// The app holds the file's security scope until this returns. The scope
    /// is the process's, so holding it in Swift lets the core open the path.
    ///
    /// `filename` is what the attachment is called; `None` takes the file's
    /// own name.
    ///
    /// `mime_type` is the caller's: the platform's own type database is what
    /// knows that `.heic` is `image/heic`, and reimplementing that in the core
    /// would be a worse answer that also had to be maintained.
    ///
    /// `preview` is what the platform could tell about the file: the
    /// original's dimensions and a JPEG or PNG thumbnail it rendered
    /// (ADR-0053 §1). The core seals the thumbnail as a blob of its own. Pass
    /// [`dto::AttachPreviewIn`] with every field `None` when there is nothing.
    ///
    /// # Errors
    ///
    /// [`BindingError::Attachment`] for a file that could not be read or
    /// changed while it was, an empty or oversized one, a thumbnail that is
    /// not a JPEG or PNG of one chunk, an unknown parent task, or a blob store
    /// that could not be written.
    pub async fn attach_file_at(
        &self,
        task: EntityRef,
        path: String,
        filename: Option<String>,
        mime_type: String,
        preview: dto::AttachPreviewIn,
    ) -> Result<dto::AttachmentItem, BindingError> {
        let core = Arc::clone(&self.inner);
        let att = self
            .off_the_caller(async move {
                sunrise_client_core::attachment_files::attach_path(
                    &core,
                    task,
                    &PathBuf::from(path),
                    filename,
                    mime_type,
                    preview.into(),
                )
                .await
            })
            .await?;
        Ok(dto::AttachmentItem::from(&att))
    }

    /// Write one attachment's plaintext to `path`, a chunk at a time, and
    /// return its size.
    ///
    /// `path` holds the whole, checked file or what it held before: the bytes
    /// are written to a file beside it that takes its name at the end. So it
    /// names a file in a directory the app may write to, such as its temporary
    /// one, and not one a save panel granted alone.
    ///
    /// # Errors
    ///
    /// [`BindingError::AttachmentNotHere`] when the bytes are not on this
    /// device. Everything else is [`BindingError::Attachment`].
    pub async fn save_attachment(&self, id: EntityRef, path: String) -> Result<u64, BindingError> {
        let core = Arc::clone(&self.inner);
        self.off_the_caller(async move {
            sunrise_client_core::attachment_files::save_to_path(&core, id, &PathBuf::from(path))
                .await
        })
        .await
    }

    /// Every attachment transfer running now, uploads and downloads.
    ///
    /// The change feed names an attachment when its transfer starts and when
    /// it ends. Between the two, a client that draws progress asks this as
    /// often as it draws.
    #[must_use]
    pub fn attachment_transfers(&self) -> Vec<dto::AttachmentTransferItem> {
        self.inner
            .attachment_transfers()
            .into_iter()
            .map(dto::AttachmentTransferItem::from)
            .collect()
    }

    /// What the relay said about the last attempt to upload `attachment`, for
    /// one that [`SunriseCore::attachment_upload_pending`] says is still only
    /// here. `None` when it said nothing.
    ///
    /// # Errors
    ///
    /// [`BindingError::Attachment`] if the vault could not be read.
    pub fn attachment_upload_hold(
        &self,
        attachment: dto::AttachmentItem,
    ) -> Result<Option<UploadHold>, BindingError> {
        Ok(self
            .inner
            .attachment_upload_hold(&attachment.to_domain()?)?)
    }

    /// [`SunriseCore::attach_file_at`] for bytes that are not in a file, such
    /// as an image on the pasteboard.
    ///
    /// # Errors
    ///
    /// As [`SunriseCore::attach_file_at`].
    pub async fn attach_file(
        &self,
        task: EntityRef,
        filename: String,
        mime_type: String,
        bytes: Vec<u8>,
        preview: dto::AttachPreviewIn,
    ) -> Result<dto::AttachmentItem, BindingError> {
        let att = self
            .inner
            .attach_file_with(task, filename, mime_type, &bytes, preview.into())
            .await?;
        Ok(dto::AttachmentItem::from(&att))
    }

    /// One attachment's thumbnail, verified, or `None` when it has none.
    ///
    /// # Errors
    ///
    /// [`BindingError::AttachmentNotHere`] when the thumbnail has not been
    /// fetched yet. Everything else is [`BindingError::Attachment`].
    pub async fn thumbnail_bytes(
        &self,
        id: EntityRef,
    ) -> Result<Option<dto::ThumbnailOut>, BindingError> {
        Ok(self
            .inner
            .thumbnail_bytes(id)
            .await?
            .map(|(mime_type, bytes)| dto::ThumbnailOut { mime_type, bytes }))
    }

    /// Report the class of network this device is on, whenever the OS says
    /// it changed. The fetch drain decides from it what to fetch unasked.
    pub fn set_network_class(&self, network: NetworkClass) {
        self.inner.set_network_class(network);
    }

    /// Hold an attachment's bytes in the cache while a preview of them is
    /// open. Release with [`SunriseCore::unpin_attachment`].
    ///
    /// # Errors
    ///
    /// [`BindingError::Attachment`] for an unknown or tombstoned id.
    pub async fn pin_attachment(&self, id: EntityRef) -> Result<(), BindingError> {
        Ok(self.inner.pin_attachment(id).await?)
    }

    /// Release one pin [`SunriseCore::pin_attachment`] took. Infallible, and
    /// valid for an attachment deleted since it was pinned.
    pub fn unpin_attachment(&self, id: EntityRef) {
        self.inner.unpin_attachment(id);
    }

    /// What this device's attachment cache holds and its limit, for
    /// Settings → Storage.
    ///
    /// # Errors
    ///
    /// [`BindingError::Attachment`] if the vault could not be read.
    pub fn attachment_cache_usage(&self) -> Result<dto::CacheUsageItem, BindingError> {
        Ok(self.inner.attachment_cache_usage()?.into())
    }

    /// Evict every evictable blob: **Clear cache**. Returns the bytes freed.
    /// Blobs not yet uploaded, thumbnails and open previews stay.
    ///
    /// # Errors
    ///
    /// [`BindingError::Attachment`] if the vault or the blob store could not
    /// be written.
    pub fn clear_attachment_cache(&self) -> Result<u64, BindingError> {
        Ok(self.inner.clear_attachment_cache()?)
    }

    /// Bring the cache under its limit now: after the limit was lowered.
    /// Returns the bytes freed.
    ///
    /// # Errors
    ///
    /// [`BindingError::Attachment`] if the vault or the blob store could not
    /// be written.
    pub fn enforce_attachment_cache(&self) -> Result<u64, BindingError> {
        Ok(self.inner.enforce_attachment_cache()?)
    }

    /// One attachment's plaintext in memory, reassembled and verified: for an
    /// image to draw. [`SunriseCore::save_attachment`] is the call for a file.
    ///
    /// # Errors
    ///
    /// [`BindingError::AttachmentNotHere`] when this device holds the metadata
    /// but not the chunks — which is a state to render, not a failure to
    /// report. Everything else is [`BindingError::Attachment`].
    pub async fn attachment_bytes(&self, id: EntityRef) -> Result<Vec<u8>, BindingError> {
        Ok(self.inner.attachment_bytes(id).await?)
    }

    /// Whether this device holds every chunk of `attachment`.
    ///
    /// A list of attachments needs this per row to choose between "open" and
    /// "not downloaded", and asking by reassembling each file would read every
    /// byte of every attachment to draw a list.
    ///
    /// # Errors
    ///
    /// [`BindingError::Attachment`] if the blob store cannot be read.
    pub fn attachment_is_local(
        &self,
        attachment: dto::AttachmentItem,
    ) -> Result<bool, BindingError> {
        Ok(self.inner.attachment_is_local(&attachment.to_domain()?)?)
    }

    /// Whether `attachment`'s bytes were attached on this device and have not
    /// reached the relay, so this device may hold the only copy.
    ///
    /// `true` for everything a vault with no relay attached, so a client that
    /// says "not uploaded yet" asks first whether it syncs at all. The change
    /// feed names the attachment when the answer changes.
    ///
    /// # Errors
    ///
    /// [`BindingError::Attachment`] if the vault could not be read.
    pub fn attachment_upload_pending(
        &self,
        attachment: dto::AttachmentItem,
    ) -> Result<bool, BindingError> {
        Ok(self
            .inner
            .attachment_upload_pending(&attachment.to_domain()?)?)
    }

    /// Download one attachment's bytes now, whatever its size, and return when
    /// they are here.
    ///
    /// What the "Download" button in `docs/02-domain/attachments.md` §Lazy
    /// fetch calls. Below the 10 MiB auto-fetch threshold a client never needs
    /// this — the sync driver fetches those unasked — and above it this is the
    /// only route to the bytes at all.
    ///
    /// `async` because it is one request for each 256 KiB chunk, and because
    /// the caller can draw how far it is
    /// ([`SunriseCore::attachment_transfers`]). It does **not** time out: the caller has the better
    /// instrument, which is a Cancel button and a person looking at it. Call
    /// [`SunriseCore::cancel_attachment_fetch`] to end it — cancelling the
    /// foreign `Task` will not, since a UniFFI async call carries no
    /// cancellation across the seam.
    ///
    /// Safe to call for an attachment already here: that case does no I/O
    /// beyond a per-chunk `exists` and returns immediately.
    ///
    /// # Errors
    ///
    /// [`BindingError::AttachmentDownloadCancelled`] when the user cancelled,
    /// which is not a failure to report, and
    /// [`BindingError::AttachmentErased`] for a file restored after every copy
    /// had been erased. Everything else is
    /// [`BindingError::Attachment`], carrying wording that distinguishes an
    /// attachment nothing ever uploaded, a vault with no sync session, and a
    /// relay that would not serve the blob.
    pub async fn fetch_attachment(&self, id: EntityRef) -> Result<(), BindingError> {
        Ok(self.inner.fetch_attachment(id).await?)
    }

    /// Stop a running download and mark the attachment `partial`.
    ///
    /// Synchronous and immediate: it releases the pending
    /// [`SunriseCore::fetch_attachment`] with
    /// [`BindingError::AttachmentDownloadCancelled`] whether or not a relay is
    /// answering. A no-op for an id with nothing outstanding.
    ///
    /// # Errors
    ///
    /// [`BindingError::Attachment`] if the vault could not be written.
    pub fn cancel_attachment_fetch(&self, id: EntityRef) -> Result<(), BindingError> {
        Ok(self.inner.cancel_attachment_fetch(id)?)
    }

    /// This device's cache state for one attachment's bytes.
    ///
    /// Read beside [`SunriseCore::attachment_is_local`] to choose what to draw:
    /// `Idle` with no local bytes is the placeholder and its Download button,
    /// `Requested` is the transfer and its Cancel button, and `Partial` is the
    /// interrupted transfer that goes on from where it was when asked again.
    ///
    /// Durable, so a row still reads `Partial` after the app is relaunched —
    /// which is the point of it being a cache state rather than a view state.
    ///
    /// # Errors
    ///
    /// [`BindingError::Attachment`] if the vault could not be read.
    pub fn attachment_fetch_state(
        &self,
        id: EntityRef,
    ) -> Result<AttachmentFetchState, BindingError> {
        Ok(self.inner.attachment_fetch_state(id)?)
    }
}

#[cfg(test)]
mod tests {
    use crate::BindingError;
    use sunrise_core::AttachError;
    use sunrise_id::{EntityKind, EntityRef};

    /// Bytes not fetched yet and a download the user cancelled are not
    /// failures, so each crosses as its own variant carrying the id; every
    /// other attachment error crosses as `Attachment` with its message.
    #[test]
    fn each_attach_error_crosses_as_what_the_client_does_next() {
        let id = EntityRef::new(EntityKind::Attachment, [7; 16]);

        let not_here = BindingError::from(AttachError::BytesNotHere { id });
        assert!(
            matches!(&not_here, BindingError::AttachmentNotHere { id: i } if *i == id.to_str()),
            "{not_here:?}"
        );

        let cancelled = BindingError::from(AttachError::FetchCancelled { id });
        assert!(
            matches!(
                &cancelled,
                BindingError::AttachmentDownloadCancelled { id: i } if *i == id.to_str()
            ),
            "{cancelled:?}"
        );
        assert_eq!(
            cancelled.to_string(),
            AttachError::FetchCancelled { id }.to_string(),
            "the message is unchanged"
        );

        let erased = BindingError::from(AttachError::Erased { id });
        assert!(
            matches!(&erased, BindingError::AttachmentErased { id: i } if *i == id.to_str()),
            "{erased:?}"
        );

        let absent = BindingError::from(AttachError::AbsentOnRelay { id });
        assert!(
            matches!(&absent, BindingError::AttachmentAbsent { id: i } if *i == id.to_str()),
            "{absent:?}"
        );

        for other in [
            AttachError::FetchUnavailable { id },
            AttachError::NotOnRelay { id },
            AttachError::SyncOffline { id },
        ] {
            let message = other.to_string();
            let crossed = BindingError::from(other);
            assert!(
                matches!(&crossed, BindingError::Attachment(m) if *m == message),
                "{crossed:?}"
            );
        }
    }
}
