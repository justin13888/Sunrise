//! Attachment bytes beside the session (issue #1490): a transfer that takes
//! for ever holds up no op, and a session that is over takes its own with it.

use super::*;
use crate::test_support::{a_task, BlobRelay};
use sunrise_sync::{BlobChunk, BlobCommit, BlobRemoval, BlobRestored, RemovedBlob};

/// Opens a blob channel for the bearer it is given.
type Channels = Arc<dyn Fn(Option<&str>) -> BoxTransport + Send + Sync>;

/// A transport with a second connection to give: the frames of `inner`, and
/// `channel`'s blob API.
struct WithChannel {
    inner: BoxTransport,
    channel: Channels,
}

#[async_trait]
impl Transport for WithChannel {
    async fn send_frame(&mut self, frame: Vec<u8>) -> Result<(), TransportError> {
        self.inner.send_frame(frame).await
    }
    async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        self.inner.recv_frame().await
    }
    async fn close(&mut self) -> Result<(), TransportError> {
        self.inner.close().await
    }
    fn blob_channel(&self, bearer: Option<&str>) -> Option<BoxTransport> {
        Some((self.channel)(bearer))
    }
}

fn with_channel(
    factory: TransportFactory,
    channel: impl Fn(Option<&str>) -> BoxTransport + Send + Sync + 'static,
) -> TransportFactory {
    let channel: Channels = Arc::new(channel);
    Arc::new(move |read: CredentialRead| {
        let dial = factory(read);
        let channel = channel.clone();
        Box::pin(async move {
            Ok(Box::new(WithChannel {
                inner: dial.await?,
                channel,
            }) as BoxTransport)
        }) as ConnectFuture
    })
}

/// A blob API that takes a request and never answers it.
struct Stuck(Arc<AtomicU64>);

#[async_trait]
impl Transport for Stuck {
    async fn send_frame(&mut self, _f: Vec<u8>) -> Result<(), TransportError> {
        unreachable!("the channel carries no frames")
    }
    async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        unreachable!("the channel carries no frames")
    }
    async fn close(&mut self) -> Result<(), TransportError> {
        Ok(())
    }
    async fn blob_init(
        &mut self,
        _stream_id: &[u8; 16],
        _chunk_count: u32,
        _size_bytes: u64,
    ) -> Result<String, TransportError> {
        self.0.fetch_add(1, AtomicOrdering::SeqCst);
        std::future::pending().await
    }
}

/// One [`BlobRelay`] behind any number of channels.
struct Shared(Arc<tokio::sync::Mutex<BlobRelay>>);

#[async_trait]
impl Transport for Shared {
    async fn send_frame(&mut self, _f: Vec<u8>) -> Result<(), TransportError> {
        unreachable!("the channel carries no frames")
    }
    async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        unreachable!("the channel carries no frames")
    }
    async fn close(&mut self) -> Result<(), TransportError> {
        Ok(())
    }
    async fn blob_init(
        &mut self,
        stream_id: &[u8; 16],
        chunk_count: u32,
        size_bytes: u64,
    ) -> Result<String, TransportError> {
        self.0
            .lock()
            .await
            .blob_init(stream_id, chunk_count, size_bytes)
            .await
    }
    async fn blob_put_chunk(
        &mut self,
        upload_id: &str,
        chunk_idx: u32,
        bytes: &[u8],
    ) -> Result<(), TransportError> {
        // A link with a round trip, so the upload is not over in one poll.
        tokio::time::sleep(Duration::from_secs(2)).await;
        self.0
            .lock()
            .await
            .blob_put_chunk(upload_id, chunk_idx, bytes)
            .await
    }
    async fn blob_finalize(
        &mut self,
        upload_id: &str,
        ciphertext_hash: &[u8; 32],
        chunk_hashes: &[[u8; 32]],
    ) -> Result<BlobCommit, TransportError> {
        self.0
            .lock()
            .await
            .blob_finalize(upload_id, ciphertext_hash, chunk_hashes)
            .await
    }
    async fn blob_fetch_chunk(
        &mut self,
        blob_id: &[u8; 16],
        chunk_idx: u32,
        grant: Option<&[u8; 16]>,
    ) -> Result<BlobChunk, TransportError> {
        self.0
            .lock()
            .await
            .blob_fetch_chunk(blob_id, chunk_idx, grant)
            .await
    }
    async fn blob_delete(
        &mut self,
        blob_id: &[u8; 16],
        removed: &RemovedBlob,
    ) -> Result<BlobRemoval, TransportError> {
        self.0.lock().await.blob_delete(blob_id, removed).await
    }
    async fn blob_restore(&mut self, blob_id: &[u8; 16]) -> Result<BlobRestored, TransportError> {
        self.0.lock().await.blob_restore(blob_id).await
    }

    async fn blob_restores_told(&mut self, as_of_ms: Option<u64>) -> Result<u64, TransportError> {
        self.0.lock().await.blob_restores_told(as_of_ms).await
    }
}

/// An upload the relay never answers, and the session goes on: it becomes
/// `Live`, and an op made meanwhile is sent.
#[tokio::test(start_paused = true)]
async fn a_transfer_that_never_ends_holds_up_no_op() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_arc(dir.path()).await;
    let task = a_task(&core).await;
    core.attach_file(task, "film.mov".into(), "video/quicktime".into(), b"frames")
        .await
        .unwrap();
    let (factory, _server, mut batches) = harness(vec![Script::default()]);
    let started = Arc::new(AtomicU64::new(0));
    let counter = started.clone();
    let mut status = core.sync_status();
    core.start_sync(with_channel(factory, move |_| {
        Box::new(Stuck(counter.clone()))
    }))
    .unwrap();
    collect_until_live(&mut status).await;
    timeout(Duration::from_secs(30), async {
        while started.load(AtomicOrdering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the upload starts");
    while batches.try_recv().is_ok() {}

    core.submit(Command::CreateTask(TaskDraft {
        title: "Written while the file is on its way".into(),
        ..Default::default()
    }))
    .await
    .unwrap();
    let sent = timeout(Duration::from_secs(5), batches.recv())
        .await
        .expect("the op is sent while the upload hangs")
        .unwrap();
    assert_eq!(sent.ops.len(), 1);
    assert_eq!(started.load(AtomicOrdering::SeqCst), 1);
}

/// A caller that syncs once and exits waits for the upload it came for, which
/// `Live` alone does not say is done.
#[tokio::test(start_paused = true)]
async fn settled_is_after_the_uploads_that_live_does_not_wait_for() {
    let dir = tempfile::tempdir().unwrap();
    let core = open_arc(dir.path()).await;
    let task = a_task(&core).await;
    let att = core
        .attach_file(task, "form.pdf".into(), "application/pdf".into(), b"hello")
        .await
        .unwrap();
    let (factory, _server, _batches) = harness(vec![Script::default()]);
    let relay = Arc::new(tokio::sync::Mutex::new(BlobRelay::default()));
    let shared = relay.clone();
    let mut status = core.sync_status();
    core.start_sync(with_channel(factory, move |_| {
        Box::new(Shared(shared.clone()))
    }))
    .unwrap();
    collect_until_live(&mut status).await;
    assert!(core.attachment_upload_pending(&att).unwrap());
    timeout(Duration::from_secs(60), core.attachment_transfers_settled())
        .await
        .expect("it settles");
    assert!(!core.attachment_upload_pending(&att).unwrap());
    assert!(relay
        .lock()
        .await
        .blobs
        .contains_key(&att.relay_blob_id().unwrap()));
}
