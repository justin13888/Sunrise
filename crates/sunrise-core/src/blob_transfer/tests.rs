use super::*;
use crate::test_support::{
    a_file_of, a_task, dropped, lose_chunks, open_vault, rate_limited, BlobRelay,
};
use std::sync::Arc;
use sunrise_domain::Attachment;

/// A vault whose one attachment is `chunks` chunks long and only on the
/// relay, and the file.
async fn only_on_the_relay(
    dir: &std::path::Path,
    chunks: usize,
) -> (Arc<Core>, BlobRelay, BlobRef, Vec<u8>, Attachment) {
    let core = open_vault(dir).await;
    let task = a_task(&core).await;
    let bytes = a_file_of(chunks);
    let att = core
        .attach_file(task, "film.mov".into(), "video/quicktime".into(), &bytes)
        .await
        .unwrap();
    let blob = BlobRef::original(&att);
    let relay = BlobRelay::holding(&core, &blob);
    lose_chunks(&core);
    (core, relay, blob, bytes, att)
}

#[tokio::test]
async fn a_download_asks_only_for_the_chunks_that_are_not_here() {
    let dir = tempfile::tempdir().unwrap();
    let (core, mut relay, blob, bytes, att) = only_on_the_relay(dir.path(), 4).await;
    let store = core.blob_store().unwrap();
    let seen = Mutex::new(Vec::new());
    relay.refuse_get = Some(Box::new(|idx| (idx == 2).then(dropped)));
    assert!(matches!(
        download(&mut relay, &store, &blob, None, |n| seen.lock().push(n)).await,
        Err(DownloadError::Transport(TransportError::Unavailable(_)))
    ));
    assert_eq!(*seen.lock(), [0, 1, 2]);

    relay.refuse_get = None;
    relay.gets.clear();
    seen.lock().clear();
    let got = download(&mut relay, &store, &blob, None, |n| seen.lock().push(n))
        .await
        .unwrap();
    assert_eq!(got, Downloaded::Complete);
    assert_eq!(relay.gets, [2, 3]);
    assert_eq!(*seen.lock(), [2, 3, 4], "it goes on from what was here");
    assert_eq!(core.attachment_bytes(att.id).await.unwrap(), bytes);
}

/// A chunk this disk damaged is fetched again, not trusted for being there.
#[tokio::test]
async fn a_stored_chunk_that_no_longer_opens_is_fetched_again() {
    let dir = tempfile::tempdir().unwrap();
    let (core, mut relay, blob, bytes, att) = only_on_the_relay(dir.path(), 3).await;
    let store = core.blob_store().unwrap();
    store.put_chunk(&blob.blob_id, 1, b"rot").unwrap();
    download(&mut relay, &store, &blob, None, |_| {})
        .await
        .unwrap();
    assert_eq!(relay.gets, [0, 1, 2]);
    assert_eq!(core.attachment_bytes(att.id).await.unwrap(), bytes);
}

/// Bytes that are not this blob's are refused, and nothing of them is kept: a
/// chunk of another, one in another's place, and a blob that ends early.
#[tokio::test]
async fn bytes_that_are_not_this_blobs_are_not_stored() {
    let dir = tempfile::tempdir().unwrap();
    let (core, relay, blob, ..) = only_on_the_relay(dir.path(), 2).await;
    let store = core.blob_store().unwrap();
    let real = relay.blobs[&blob.relay_id].clone();
    for served in [
        vec![b"not a chunk at all".to_vec(), real[1].clone()],
        vec![real[1].clone(), real[0].clone()],
        vec![],
    ] {
        let mut lying = BlobRelay::default();
        lying.blobs.insert(blob.relay_id, served);
        assert_eq!(
            download(&mut lying, &store, &blob, None, |_| {})
                .await
                .unwrap(),
            Downloaded::Rejected
        );
        assert!(store.held_chunks(&blob.blob_id).unwrap().is_empty());
    }
    assert_eq!(
        download(&mut BlobRelay::default(), &store, &blob, None, |_| {})
            .await
            .unwrap(),
        Downloaded::Absent
    );
}

/// Every chunk opens and the file is not the one the attachment names: none
/// of it is kept, so nothing ever finds the blob whole.
#[tokio::test]
async fn a_file_with_another_content_hash_is_not_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (core, mut relay, mut blob, ..) = only_on_the_relay(dir.path(), 2).await;
    let store = core.blob_store().unwrap();
    blob.content_hash = [9; 32];
    assert_eq!(
        download(&mut relay, &store, &blob, None, |_| {})
            .await
            .unwrap(),
        Downloaded::Rejected
    );
    assert!(store.held_chunks(&blob.blob_id).unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_download_waits_out_the_relays_rate_limit() {
    let dir = tempfile::tempdir().unwrap();
    let (core, mut relay, blob, ..) = only_on_the_relay(dir.path(), 2).await;
    let store = core.blob_store().unwrap();
    let mut limited = 2;
    relay.refuse_get = Some(Box::new(move |_| {
        (limited > 0).then(|| {
            limited -= 1;
            rate_limited(20)
        })
    }));
    let started = tokio::time::Instant::now();
    let got = download(&mut relay, &store, &blob, None, |_| {})
        .await
        .unwrap();
    assert_eq!(got, Downloaded::Complete);
    assert_eq!(started.elapsed(), Duration::from_secs(40));

    lose_chunks_of(&store, &blob);
    relay.refuse_get = Some(Box::new(|_| Some(rate_limited(61))));
    let started = tokio::time::Instant::now();
    download(&mut relay, &store, &blob, None, |_| {})
        .await
        .unwrap_err();
    assert_eq!(started.elapsed(), Duration::ZERO, "a wait past the total");
}

fn lose_chunks_of(store: &BlobStore, blob: &BlobRef) {
    store.delete_all(&blob.blob_id).unwrap();
}

#[tokio::test]
async fn a_record_is_read_to_its_end() {
    let mut relay = BlobRelay::default();
    relay
        .blobs
        .insert([1; 16], vec![b"ab".to_vec(), b"cd".to_vec(), b"e".to_vec()]);
    relay.blobs.insert([2; 16], vec![]);
    assert_eq!(
        read_record(&mut relay, &[1; 16], None).await.unwrap(),
        Some(b"abcde".to_vec())
    );
    assert!(read_record(&mut relay, &[2; 16], None).await.is_err());
    assert_eq!(read_record(&mut relay, &[3; 16], None).await.unwrap(), None);
}

/// What a client draws: nothing, then the share of the file that has
/// arrived, then nothing, with an event at each end.
#[tokio::test]
async fn a_running_transfer_can_be_watched() {
    let dir = tempfile::tempdir().unwrap();
    let (core, _relay, blob, bytes, att) = only_on_the_relay(dir.path(), 3).await;
    let mut changes = core.changes();
    assert!(core.attachment_transfers().is_empty());
    let progress = Transferring::start(
        &core,
        blob.blob_id,
        Some(att.id),
        blob.size_bytes,
        TransferDirection::Download,
    );
    assert!(core.transfers().is_moving(&blob.blob_id));
    assert!(core.attachment_transfers().is_empty());
    progress.at(2);
    assert_eq!(changes.try_recv().unwrap(), DomainEvent::Updated(att.id));
    assert_eq!(
        core.attachment_transfers(),
        [AttachmentTransfer {
            attachment: att.id,
            direction: TransferDirection::Download,
            done_bytes: 2 * CHUNK_PLAINTEXT_LEN as u64,
            total_bytes: bytes.len() as u64,
        }]
    );
    progress.at(3);
    assert_eq!(
        core.attachment_transfers()[0].done_bytes,
        bytes.len() as u64
    );
    assert!(core.transfers().is_moving(&blob.blob_id));
    drop(progress);
    assert_eq!(changes.try_recv().unwrap(), DomainEvent::Updated(att.id));
    assert!(core.attachment_transfers().is_empty());
    assert!(!core.transfers().is_moving(&blob.blob_id));
}

/// Settled is both lanes having answered every ask, and a driver with no
/// lanes has nothing to wait for.
#[tokio::test]
async fn settled_waits_for_both_lanes_and_for_neither_without_any() {
    let signals = TransferSignals::default();
    signals.wake();
    signals.settled().await;

    signals.lanes_opened();
    let settled = |s: &TransferSignals| futures_now(s.settled());
    assert!(!settled(&signals));
    signals.finished(Lane::Up, signals.asked());
    assert!(!settled(&signals));
    signals.finished(Lane::Down, signals.asked());
    assert!(settled(&signals));
    let answered = signals.asked();
    signals.wake();
    assert!(!settled(&signals), "a later ask is not answered yet");
    signals.finished(Lane::Up, answered);
    signals.finished(Lane::Down, answered);
    assert!(!settled(&signals), "nor by a pass from before it");
}

/// Whether `f` is ready at once.
fn futures_now(f: impl std::future::Future<Output = ()>) -> bool {
    let mut f = std::pin::pin!(f);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    f.as_mut().poll(&mut cx).is_ready()
}

#[test]
fn the_unasked_retry_doubles_to_an_hour_and_survives_a_clock_set_back() {
    let signals = TransferSignals::default();
    let id = [1u8; 16];
    assert!(signals.retry_due(&id, 0));
    assert_eq!(signals.next_retry_ms(0), None);
    let mut now = 1_000_000_000;
    for n in 0..20u32 {
        signals.retry_later(id, now);
        let wait = (UNASKED_RETRY_BASE_MS << n.min(16)).min(UNASKED_RETRY_MAX_MS);
        assert_eq!(signals.next_retry_ms(now), Some(wait));
        assert!(!signals.retry_due(&id, now + wait - 1));
        assert!(signals.retry_due(&id, now + wait));
        assert_eq!(
            signals.next_retry_ms(now + wait),
            None,
            "due is not waiting"
        );
        now += wait;
    }
    assert!(signals.retry_due(&id, 0), "set back past the longest wait");
    signals.retry_clear(&id);
    assert!(signals.retry_due(&id, now));
}

/// The chunks of a transfer that is running are not the cache's to evict.
#[tokio::test]
async fn a_blob_being_transferred_is_not_evicted() {
    let dir = tempfile::tempdir().unwrap();
    let (core, mut relay, blob, _, att) = only_on_the_relay(dir.path(), 2).await;
    crate::test_support::arrive(&core, &blob, &mut relay).await;
    core.clear_blob_upload(&blob.blob_id).unwrap();
    let moving = Transferring::start(
        &core,
        blob.blob_id,
        None,
        blob.size_bytes,
        TransferDirection::Download,
    );
    assert_eq!(core.clear_attachment_cache().unwrap(), 0);
    drop(moving);
    assert!(core.clear_attachment_cache().unwrap() > 0);
    assert!(!core.attachment_is_local(&att).unwrap());
}
