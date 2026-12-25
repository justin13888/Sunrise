use super::*;
use crate::attach::{AttachPreview, ThumbnailImage};
use crate::blob_sync::{down_pass, up_pass};
use crate::commands::Command;
use crate::test_support::{
    a_task, dropped, open_stepped, redo_attach, reopen_stepped, sealed_chunks, BlobRelay,
    SteppedClock,
};
use std::sync::Arc;
use sunrise_id::EntityRef;

const DAY_MS: u64 = 24 * 60 * 60 * 1_000;

/// A vault in a `Live` session, with one attached file that a relay has.
struct Fixture {
    dir: tempfile::TempDir,
    core: Arc<Core>,
    clock: Arc<SteppedClock>,
    relay: BlobRelay,
    task: EntityRef,
    att: Attachment,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (core, clock) = open_stepped(dir.path()).await;
        core.pretend_sync_state(SyncState::Live);
        let task = a_task(&core).await;
        let att = core
            .attach_file(task, "form.pdf".into(), "application/pdf".into(), b"hello")
            .await
            .unwrap();
        let mut relay = BlobRelay::default();
        up_pass(&core, &mut relay).await.unwrap();
        assert!(relay.blobs.contains_key(&att.relay_blob_id().unwrap()));
        Self {
            dir,
            core,
            clock,
            relay,
            task,
            att,
        }
    }

    fn relay_id(&self) -> [u8; 16] {
        self.att.relay_blob_id().unwrap()
    }

    async fn submit(&self, cmd: Command) {
        self.core.submit(cmd).await.unwrap();
    }

    /// The driver's own pass, `days` later.
    async fn pass_after(&mut self, days: u64) {
        self.clock.advance(days * DAY_MS);
        up_pass(&self.core, &mut self.relay).await.unwrap();
    }

    fn local(&self) -> bool {
        self.core.attachment_is_local(&self.att).unwrap()
    }

    fn removals(&self) -> i64 {
        self.core
            .db()
            .conn()
            .query_row("SELECT COUNT(*) FROM blob_removals", [], |r| r.get(0))
            .unwrap()
    }
}

#[tokio::test]
async fn a_removed_file_is_erased_after_thirty_days_here_and_on_the_relay() {
    let mut f = Fixture::new().await;
    f.submit(Command::DetachFile(f.att.id)).await;
    f.pass_after(0).await;
    f.pass_after(29).await;
    assert!(f.local());
    assert!(f.relay.deletes.is_empty());

    f.pass_after(1).await;
    assert!(!f.local());
    assert_eq!(f.core.attachment_cache_usage().unwrap().used_bytes, 0);
    let (blob, op) = f.relay.deletes[0];
    assert_eq!(blob, f.relay_id());
    // The op the relay has to see acknowledged is the detach itself.
    let winner = removing_op(f.core.db().conn(), &{
        let mut gone = f.att.clone();
        gone.deleted = true;
        gone
    })
    .unwrap();
    assert_eq!(Some(op), winner);
    assert_eq!(op.device_id, f.core.device_id());

    f.pass_after(40).await;
    assert_eq!(f.relay.deletes.len(), 1, "asked once");
}

/// A thumbnail is a blob of its own and goes with its original.
#[tokio::test]
async fn a_removed_attachments_thumbnail_is_erased_with_it() {
    let mut f = Fixture::new().await;
    let pictured = f
        .core
        .attach_file_with(
            f.task,
            "photo.jpg".into(),
            "image/jpeg".into(),
            b"original",
            AttachPreview {
                thumbnail: Some(ThumbnailImage {
                    mime_type: "image/jpeg".into(),
                    bytes: vec![0xFF, 0xD8, 0xFF, 0xE0],
                }),
                ..AttachPreview::default()
            },
        )
        .await
        .unwrap();
    f.pass_after(0).await;
    f.submit(Command::DetachFile(pictured.id)).await;
    f.pass_after(0).await;
    f.pass_after(30).await;
    let mut asked: Vec<_> = f.relay.deletes.iter().map(|(id, _)| *id).collect();
    asked.sort_unstable();
    let mut named = vec![
        BlobRef::original(&pictured).relay_id,
        BlobRef::thumbnail(&pictured).unwrap().relay_id,
    ];
    named.sort_unstable();
    assert_eq!(asked, named);
    let held = f.core.blob_store().unwrap().held_blobs().unwrap();
    assert_eq!(held.len(), 1, "the file nobody removed: {held:?}");
    assert!(f.local());
}

/// Deleting a task removes its files, and restoring it inside the 30 days
/// means they were never at risk.
#[tokio::test]
async fn a_restored_tasks_files_are_kept() {
    let mut f = Fixture::new().await;
    f.submit(Command::DeleteTask(f.task)).await;
    f.pass_after(0).await;
    assert_eq!(f.removals(), 1);
    f.pass_after(29).await;
    f.submit(Command::Restore(f.task)).await;
    f.pass_after(0).await;
    assert_eq!(f.removals(), 0);
    f.pass_after(100).await;
    assert!(f.local());
    assert!(f.relay.deletes.is_empty());
    assert_eq!(
        f.core.attachment_bytes(f.att.id).await.unwrap(),
        b"hello".to_vec()
    );

    // Deleted again, it has its 30 days again.
    f.submit(Command::DeleteTask(f.task)).await;
    f.pass_after(0).await;
    f.pass_after(29).await;
    assert!(f.local());
    f.pass_after(1).await;
    assert!(!f.local());
    assert_eq!(f.relay.deletes.len(), 1);
}

/// Undoing an attach and redoing it makes a second attachment of the same
/// blob, which keeps it; and one of two removed keeps it for the other.
#[tokio::test]
async fn a_blob_another_attachment_uses_is_never_erased() {
    let mut f = Fixture::new().await;
    f.submit(Command::DetachFile(f.att.id)).await;
    f.pass_after(0).await;
    f.pass_after(20).await;
    let again = f.core.submit(redo_attach(&f.att)).await.unwrap().entity;
    f.pass_after(100).await;
    assert!(f.local() && f.relay.deletes.is_empty());
    assert_eq!(
        f.core.attachment_bytes(again).await.unwrap(),
        b"hello".to_vec()
    );

    f.submit(Command::DetachFile(again)).await;
    f.pass_after(0).await;
    f.pass_after(30).await;
    assert!(!f.local());
    assert_eq!(f.relay.deletes.len(), 1);
}

/// A device that may be behind erases nothing: the restore could be the next
/// op to arrive.
#[tokio::test]
async fn nothing_is_erased_before_the_session_is_live() {
    let mut f = Fixture::new().await;
    f.submit(Command::DetachFile(f.att.id)).await;
    f.pass_after(0).await;
    f.core.pretend_sync_state(SyncState::CatchingUp);
    f.pass_after(60).await;
    assert!(f.local() && f.relay.deletes.is_empty());
    f.core.pretend_sync_state(SyncState::Live);
    f.pass_after(0).await;
    assert!(!f.local());
}

/// The 30 days run from when this device saw the removal, so one that was
/// away for months does not erase a file the day it hears.
#[tokio::test]
async fn a_device_that_was_away_starts_its_own_thirty_days() {
    let mut f = Fixture::new().await;
    f.submit(Command::DetachFile(f.att.id)).await;
    // No session for 200 days, then the op arrives.
    f.pass_after(200).await;
    assert!(f.local());
    f.pass_after(29).await;
    assert!(f.local());
    f.pass_after(1).await;
    assert!(!f.local());
}

/// A link that dropped in the middle is the next pass's to finish.
#[tokio::test]
async fn an_erasure_that_was_cut_off_is_finished_by_the_next_pass() {
    /// A relay whose delete never gets through.
    struct NoDeletes;
    #[async_trait::async_trait]
    impl Transport for NoDeletes {
        async fn send_frame(&mut self, _frame: Vec<u8>) -> Result<(), TransportError> {
            Ok(())
        }
        async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
            Ok(None)
        }
        async fn close(&mut self) -> Result<(), TransportError> {
            Ok(())
        }
        async fn blob_delete(
            &mut self,
            _blob_id: &[u8; 16],
            _removed_by: &RemovingOp,
        ) -> Result<bool, TransportError> {
            Err(dropped())
        }
    }
    let mut f = Fixture::new().await;
    f.submit(Command::DetachFile(f.att.id)).await;
    f.pass_after(0).await;
    f.clock.advance(30 * DAY_MS);
    assert_eq!(settle_removals(&f.core, &mut NoDeletes).await, Ok(()));
    assert!(f.local(), "the relay first: it is the one that has to hear");
    f.pass_after(0).await;
    assert!(!f.local());
    assert_eq!(f.relay.deletes.len(), 1);
}

/// Restored after the 30 days and inside the relay's grace: the relay calls
/// its reclaim off, and this device downloads the file again.
#[tokio::test]
async fn a_file_restored_late_comes_back_from_the_relay() {
    let mut f = Fixture::new().await;
    f.submit(Command::DeleteTask(f.task)).await;
    f.pass_after(0).await;
    f.pass_after(30).await;
    assert!(!f.local());
    assert!(f.relay.deleted.contains(&f.relay_id()));

    f.submit(Command::Restore(f.task)).await;
    f.pass_after(1).await;
    assert!(f.relay.deleted.is_empty());
    assert_eq!(f.removals(), 0);
    down_pass(&f.core, &mut f.relay).await.unwrap();
    assert!(f.local());
}

/// Another device asked for the reclaim and it happened. One that still has
/// the file sends it again.
#[tokio::test]
async fn a_file_the_relay_reclaimed_is_sent_again_by_a_device_that_has_it() {
    let mut f = Fixture::new().await;
    f.submit(Command::DeleteTask(f.task)).await;
    f.pass_after(0).await;
    f.relay.blobs.clear();
    f.submit(Command::Restore(f.task)).await;
    f.pass_after(1).await;
    assert!(f.relay.blobs.contains_key(&f.relay_id()));
    assert_eq!(f.removals(), 0);
}

/// Restored after everyone erased it: the file is gone, and is known to be. If
/// a device that was away turns up with it, it opens again.
#[tokio::test]
async fn a_file_erased_everywhere_is_reported_as_lost() {
    let mut f = Fixture::new().await;
    let chunks = sealed_chunks(&f.core, &BlobRef::original(&f.att));
    f.submit(Command::DeleteTask(f.task)).await;
    f.pass_after(0).await;
    f.pass_after(30).await;
    f.relay.blobs.clear();
    f.submit(Command::Restore(f.task)).await;
    f.pass_after(30).await;
    assert!(f.core.blob_is_lost(&f.att.blob_id).unwrap());

    f.relay.blobs.insert(f.relay_id(), chunks);
    f.clock.advance(DAY_MS);
    down_pass(&f.core, &mut f.relay).await.unwrap();
    assert!(!f.core.blob_is_lost(&f.att.blob_id).unwrap());
    assert!(f.local());
}

/// A file whose uploader is slow, on a task deleted and restored meanwhile,
/// is late and not lost: nothing was ever let go.
#[tokio::test]
async fn a_file_nobody_uploaded_yet_is_not_lost() {
    let mut f = Fixture::new().await;
    f.relay.blobs.clear();
    crate::test_support::lose_chunks(&f.core);
    f.submit(Command::DeleteTask(f.task)).await;
    f.pass_after(0).await;
    f.submit(Command::Restore(f.task)).await;
    f.pass_after(0).await;
    assert!(!f.core.blob_is_lost(&f.att.blob_id).unwrap());
    assert_eq!(f.removals(), 0);
}

/// A vault that never syncs erases at launch, unless another device is in it.
#[tokio::test]
async fn a_vault_with_one_device_erases_at_launch() {
    for paired in [false, true] {
        let f = Fixture::new().await;
        if paired {
            f.core
                .db()
                .conn()
                .execute(
                    "INSERT INTO devices (device_id, cert_blob, nickname, platform, created_at_ms)
                     VALUES (?, x'00', 'phone', 'ios', 0)",
                    [&[0xEEu8; 16][..]],
                )
                .unwrap();
        }
        f.submit(Command::DetachFile(f.att.id)).await;
        let Fixture {
            dir,
            core,
            clock,
            att,
            ..
        } = f;
        drop(Arc::into_inner(core).expect("the only handle"));
        let core = reopen_stepped(dir.path(), &clock).await;
        assert!(core.attachment_is_local(&att).unwrap());
        drop(Arc::into_inner(core).expect("the only handle"));
        clock.advance(30 * DAY_MS);
        let core = reopen_stepped(dir.path(), &clock).await;
        assert_eq!(core.attachment_is_local(&att).unwrap(), paired);
    }
}
