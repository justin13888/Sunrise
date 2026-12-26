use super::*;
use crate::attach::{AttachPreview, ThumbnailImage};
use crate::blob_sync::{down_pass, up_pass};
use crate::commands::Command;
use crate::config::Clock as _;
use crate::test_support::{
    a_task, dropped, lose_chunks, open_stepped, redo_attach, reopen_stepped, sealed_chunks,
    BlobRelay, SteppedClock,
};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use sunrise_error::ErrorCode;
use sunrise_id::EntityRef;
use sunrise_sync::{Transport, TransportError};

const DAY: u64 = 24 * 60 * 60 * 1_000;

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
        let mut relay = BlobRelay {
            clock: Some(clock.clone()),
            ..BlobRelay::default()
        };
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

    fn on_relay(&self) -> bool {
        self.relay.blobs.contains_key(&self.relay_id())
    }

    async fn submit(&self, cmd: Command) {
        self.core.submit(cmd).await.unwrap();
    }

    /// The driver's own pass, `days` later, and the relay's after it.
    async fn pass_after(&mut self, days: u64) {
        self.clock.advance(days * DAY);
        up_pass(&self.core, &mut self.relay).await.unwrap();
        self.relay.collect();
    }

    /// Close the vault and open it again `days` later, with no session.
    async fn relaunch_after(self, days: u64) -> Self {
        let Self {
            dir,
            core,
            clock,
            relay,
            task,
            att,
        } = self;
        drop(Arc::into_inner(core).expect("the only handle"));
        clock.advance(days * DAY);
        let core = reopen_stepped(dir.path(), &clock).await;
        Self {
            dir,
            core,
            clock,
            relay,
            task,
            att,
        }
    }

    /// Another device's vault row, which is what makes this one of several.
    fn pair_another(&self) {
        self.core
            .db()
            .conn()
            .execute(
                "INSERT INTO devices (device_id, cert_blob, nickname, platform, created_at_ms)
                 VALUES (?, x'00', 'phone', 'ios', 0)",
                [&[0xEEu8; 16][..]],
            )
            .unwrap();
    }

    fn local(&self) -> bool {
        self.core.attachment_is_local(&self.att).unwrap()
    }

    fn lost(&self) -> bool {
        self.core.blob_is_lost(&self.att.blob_id).unwrap()
    }

    fn removals(&self) -> i64 {
        self.core
            .db()
            .conn()
            .query_row("SELECT COUNT(*) FROM blob_removals", [], |r| r.get(0))
            .unwrap()
    }

    /// What removed the file, as the vault says now.
    fn removed_by(&self) -> RemovingOp {
        removed_blob(self.core.db().conn(), &self.att.blob_id)
            .unwrap()
            .expect("removed")
            .1
            .expect("by an op")
            .op()
    }
}

/// What a [`Meddling`] relay waits for before it answers a deletion.
type Meanwhile<'a> = Pin<Box<dyn Future<Output = Result<(), TransportError>> + Send + 'a>>;

/// A relay on whose answer to a deletion something happens first.
struct Meddling<'a> {
    relay: &'a mut BlobRelay,
    on_delete: Box<dyn FnMut() -> Meanwhile<'a> + Send + Sync + 'a>,
}

#[async_trait::async_trait]
impl Transport for Meddling<'_> {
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
        blob_id: &[u8; 16],
        removed: &RemovedBlob,
    ) -> Result<BlobRemoval, TransportError> {
        let answer = self.relay.blob_delete(blob_id, removed).await?;
        (self.on_delete)().await?;
        Ok(answer)
    }
    async fn blob_restore(&mut self, blob_id: &[u8; 16]) -> Result<BlobRestored, TransportError> {
        self.relay.blob_restore(blob_id).await
    }
    async fn blob_restores_told(&mut self, as_of_ms: Option<u64>) -> Result<u64, TransportError> {
        self.relay.blob_restores_told(as_of_ms).await
    }
}

#[tokio::test]
async fn a_removed_file_is_gone_thirty_days_after_its_deletion() {
    let mut f = Fixture::new().await;
    f.submit(Command::DetachFile(f.att.id)).await;
    f.pass_after(0).await;
    let (blob, said) = f.relay.deletes[0];
    assert_eq!(blob, f.relay_id());
    // The op the relay has to see acknowledged is the detach itself.
    assert_eq!(said.removed_by, f.removed_by());
    assert_eq!(said.removed_by.device_id, f.core.device_id());
    assert!(!said.period_over);

    f.pass_after(29).await;
    assert!(f.local() && f.on_relay());
    assert_eq!(f.relay.deletes.len(), 1, "asked again when it is over");

    f.pass_after(1).await;
    assert!(!f.local() && !f.on_relay());
    assert_eq!(f.core.attachment_cache_usage().unwrap().used_bytes, 0);
    f.pass_after(1).await;
    let asked = f.relay.deletes.len();
    f.pass_after(40).await;
    assert_eq!(f.relay.deletes.len(), asked, "and not once it is gone");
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
    for blob in [
        BlobRef::original(&pictured),
        BlobRef::thumbnail(&pictured).unwrap(),
    ] {
        assert!(f.relay.collected.contains(&blob.relay_id));
    }
    let held = f.core.blob_store().unwrap().held_blobs().unwrap();
    assert_eq!(held.len(), 1, "the file nobody removed: {held:?}");
    assert!(f.local() && f.on_relay());
}

/// Deleting a task removes its files, and restoring it inside the 30 days
/// means they were never at risk. Deleted again, it has its 30 days again,
/// whether a pass ran in between or not.
#[tokio::test]
async fn a_second_deletion_has_thirty_days_of_its_own() {
    for looked in [true, false] {
        let mut f = Fixture::new().await;
        f.submit(Command::DeleteTask(f.task)).await;
        f.pass_after(0).await;
        assert_eq!(f.removals(), 1);
        f.clock.advance(29 * DAY);
        f.submit(Command::Restore(f.task)).await;
        if looked {
            f.pass_after(0).await;
            assert_eq!(f.removals(), 0);
            assert!(f.relay.removals.is_empty(), "called off");
        }
        f.submit(Command::DeleteTask(f.task)).await;
        f.pass_after(0).await;
        f.pass_after(1).await;
        assert!(f.local() && f.on_relay(), "looked: {looked}");
        f.pass_after(28).await;
        assert!(f.local() && f.on_relay(), "looked: {looked}");
        f.pass_after(1).await;
        assert!(!f.local() && !f.on_relay(), "looked: {looked}");
    }
}

/// The same for a vault that never has a session.
#[tokio::test]
async fn a_second_deletion_has_thirty_days_of_its_own_without_a_session() {
    let mut f = Fixture::new().await;
    f.submit(Command::DeleteTask(f.task)).await;
    for _ in 0..29 {
        f = f.relaunch_after(1).await;
    }
    f.submit(Command::Restore(f.task)).await;
    f = f.relaunch_after(1).await;
    assert_eq!(f.removals(), 0);
    f.submit(Command::DeleteTask(f.task)).await;
    for _ in 0..31 {
        f = f.relaunch_after(1).await;
        assert!(f.local());
    }
    f = f.relaunch_after(1).await;
    assert!(!f.local());
}

/// The relay let the file go under one deletion while this device had already
/// restored it and deleted it again. This copy is the only one there is, and
/// the second deletion has 30 days like any other.
#[tokio::test]
async fn a_copy_the_relay_no_longer_has_keeps_its_own_thirty_days() {
    let mut f = Fixture::new().await;
    f.submit(Command::DeleteTask(f.task)).await;
    f.pass_after(0).await;
    let first = f.removed_by();
    f.submit(Command::Restore(f.task)).await;
    f.submit(Command::DeleteTask(f.task)).await;
    // Another device, which knows of neither, sees the first one through.
    f.clock.advance(31 * DAY);
    let removed = RemovedBlob {
        removed_by: first,
        removed_for_ms: 0,
        period_over: true,
    };
    let relay_id = f.relay_id();
    f.relay.blob_delete(&relay_id, &removed).await.unwrap();
    f.relay.collect();
    assert!(!f.on_relay());

    f.submit(Command::Restore(f.task)).await;
    f.submit(Command::DeleteTask(f.task)).await;
    f.pass_after(0).await;
    f.pass_after(29).await;
    assert!(f.local(), "29 days after the last deletion");
    f.submit(Command::Restore(f.task)).await;
    f.pass_after(0).await;
    assert!(f.on_relay(), "sent again by the one that has it");
    f.submit(Command::DeleteTask(f.task)).await;
    f.pass_after(0).await;
    f.pass_after(30).await;
    assert!(!f.local() && !f.on_relay());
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
    assert!(f.local() && f.on_relay() && f.relay.removals.is_empty());
    assert_eq!(
        f.core.attachment_bytes(again).await.unwrap(),
        b"hello".to_vec()
    );

    f.submit(Command::DetachFile(again)).await;
    f.pass_after(0).await;
    f.pass_after(29).await;
    assert!(f.local() && f.on_relay(), "counted from the second removal");
    f.pass_after(1).await;
    assert!(!f.local() && !f.on_relay());
}

/// A file whose task was deleted after it went when the file did.
#[tokio::test]
async fn deleting_the_task_of_a_removed_file_changes_nothing() {
    let mut f = Fixture::new().await;
    f.submit(Command::DetachFile(f.att.id)).await;
    f.pass_after(0).await;
    f.clock.advance(20 * DAY);
    f.submit(Command::DeleteTask(f.task)).await;
    f.pass_after(10).await;
    assert!(!f.local() && !f.on_relay());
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
    assert!(f.local() && f.on_relay());
    f.core.pretend_sync_state(SyncState::Live);
    f.pass_after(0).await;
    assert!(!f.local() && !f.on_relay());
}

/// A file deleted offline on a device in daily use is gone 30 days after it
/// was deleted, and not 30 days after the relay heard. It takes two more: one
/// to the first look, and one a jump of the clock could have added. Months in
/// one gap count for a day: no clock can prove them.
#[tokio::test]
async fn time_offline_counts_as_far_as_it_was_witnessed() {
    let mut f = Fixture::new().await;
    f.pair_another();
    f.submit(Command::DetachFile(f.att.id)).await;
    for _ in 0..12 {
        f = f.relaunch_after(1).await;
    }
    f.core.pretend_sync_state(SyncState::Live);
    f.pass_after(0).await;
    assert_eq!(f.relay.deletes[0].1.removed_for_ms, 10 * DAY);
    f.pass_after(19).await;
    assert!(f.local() && f.on_relay());
    f.pass_after(1).await;
    assert!(!f.local() && !f.on_relay());

    let mut f = Fixture::new().await;
    f.submit(Command::DetachFile(f.att.id)).await;
    f.pass_after(200).await;
    f.pass_after(29).await;
    assert!(f.local() && f.on_relay());
    f.pass_after(1).await;
    assert!(!f.local() && !f.on_relay());
}

/// A clock set years ahead, at the deletion or after it, erases nothing early.
#[tokio::test]
async fn a_clock_that_jumps_ahead_erases_nothing() {
    let mut f = Fixture::new().await;
    f.submit(Command::DetachFile(f.att.id)).await;
    f = f.relaunch_after(3_650).await;
    f = f.relaunch_after(0).await;
    assert!(f.local(), "a vault on its own");

    f.core.pretend_sync_state(SyncState::Live);
    // The relay's clock did not jump.
    let relays = Arc::new(SteppedClock::at(f.clock.now_ms() - 3_650 * DAY));
    f.relay.clock = Some(relays.clone());
    f.pass_after(0).await;
    f.pass_after(1).await;
    assert!(f.local() && f.on_relay(), "nor one with a relay");
    for _ in 0..30 {
        relays.advance(DAY);
        f.pass_after(1).await;
    }
    assert!(!f.local() && !f.on_relay());
}

/// A relay whose clock jumped does not get this device's word that the 30 days
/// are over, nor its copy.
#[tokio::test]
async fn a_relay_clock_that_jumps_ahead_erases_nothing() {
    let mut f = Fixture::new().await;
    let relays = Arc::new(SteppedClock::at(f.clock.now_ms()));
    f.relay.clock = Some(relays.clone());
    f.submit(Command::DetachFile(f.att.id)).await;
    relays.advance(3_650 * DAY);
    f.pass_after(0).await;
    relays.advance(3_650 * DAY);
    f.pass_after(29).await;
    f.pass_after(0).await;
    assert!(f.local() && f.on_relay());
}

/// A link that dropped in the middle is the next pass's to finish.
#[tokio::test]
async fn an_erasure_that_was_cut_off_is_finished_by_the_next_pass() {
    let mut f = Fixture::new().await;
    f.submit(Command::DetachFile(f.att.id)).await;
    f.pass_after(0).await;
    f.clock.advance(30 * DAY);
    let mut relay = Meddling {
        relay: &mut f.relay,
        on_delete: Box::new(|| Box::pin(async { Err(dropped()) })),
    };
    assert_eq!(settle_removals(&f.core, &mut relay).await, Ok(()));
    drop(relay);
    assert!(f.local(), "nothing goes on an answer that did not come");
    f.pass_after(0).await;
    assert!(!f.local() && !f.on_relay());
}

/// The restore arrives while the relay is being asked. Its answer is about a
/// file that was removed, and this one no longer is.
#[tokio::test]
async fn a_restore_during_the_request_keeps_the_file() {
    let mut f = Fixture::new().await;
    f.submit(Command::DeleteTask(f.task)).await;
    f.pass_after(0).await;
    f.clock.advance(30 * DAY);
    let (core, task) = (f.core.clone(), f.task);
    let mut relay = Meddling {
        relay: &mut f.relay,
        on_delete: Box::new(|| {
            Box::pin(async {
                core.submit(Command::Restore(task)).await.expect("restore");
                Ok(())
            })
        }),
    };
    assert_eq!(settle_removals(&f.core, &mut relay).await, Ok(()));
    drop(relay);
    assert!(f.local());
    f.pass_after(0).await;
    assert!(f.relay.removals.is_empty(), "and the relay is told");
    f.pass_after(60).await;
    assert!(f.local() && f.on_relay());
}

/// A relay from before this answered a deletion refuses one, and keeps
/// everything. So does this device, and the refusal of one file does not hold
/// up another.
#[tokio::test]
async fn a_relay_that_refuses_a_deletion_keeps_the_file() {
    let mut f = Fixture::new().await;
    f.submit(Command::DetachFile(f.att.id)).await;
    let refusal = || TransportError::Server {
        code: ErrorCode::SyncOpInvalid.as_str(),
        message: "unknown field".into(),
        retry_after: None,
    };
    for _ in 0..4 {
        f.clock.advance(20 * DAY);
        let mut relay = Meddling {
            relay: &mut f.relay,
            on_delete: Box::new(|| Box::pin(async { Err(refusal()) })),
        };
        assert_eq!(settle_removals(&f.core, &mut relay).await, Ok(()));
        // Asked about once a day, not at every pass.
        let asked = relay.relay.deletes.len();
        assert_eq!(settle_removals(&f.core, &mut relay).await, Ok(()));
        assert_eq!(relay.relay.deletes.len(), asked);
    }
    assert!(f.local() && f.on_relay());
}

/// Restored after this device let its copy go and before the relay did: the
/// relay calls it off, and this device downloads the file again.
#[tokio::test]
async fn a_file_restored_late_comes_back_from_the_relay() {
    let mut f = Fixture::new().await;
    f.submit(Command::DeleteTask(f.task)).await;
    f.pass_after(0).await;
    f.clock.advance(30 * DAY);
    up_pass(&f.core, &mut f.relay).await.unwrap();
    assert!(!f.local() && f.on_relay());

    f.submit(Command::Restore(f.task)).await;
    f.pass_after(1).await;
    assert!(f.on_relay() && f.relay.removals.is_empty());
    assert_eq!(f.removals(), 0);
    down_pass(&f.core, &mut f.relay).await.unwrap();
    assert!(f.local());
}

/// The relay let the file go on another device's word. One that still has it
/// sends it again, and does not have to have seen the removal: a device that
/// was away gets the deletion and the restore together.
#[tokio::test]
async fn a_file_the_relay_reclaimed_is_sent_again_by_a_device_that_has_it() {
    for saw_the_removal in [true, false] {
        let mut f = Fixture::new().await;
        f.submit(Command::DeleteTask(f.task)).await;
        if saw_the_removal {
            f.pass_after(0).await;
        }
        f.relay.blobs.clear();
        f.relay.collected.insert(f.relay_id());
        f.submit(Command::Restore(f.task)).await;
        f.pass_after(1).await;
        assert!(f.on_relay(), "saw it: {saw_the_removal}");
        assert_eq!(f.removals(), 0);
        let asked = f.relay.restores.len();
        f.pass_after(9).await;
        assert_eq!(f.relay.restores.len(), asked, "one restore, one request");
    }
}

/// Restored after every copy was erased: the file is gone, and is known to be,
/// on a device that never recorded letting anything go too. If a device that
/// was away turns up with it, it opens again.
#[tokio::test]
async fn a_file_erased_everywhere_is_reported_as_lost() {
    for saw_the_removal in [true, false] {
        let mut f = Fixture::new().await;
        let chunks = sealed_chunks(&f.core, &BlobRef::original(&f.att));
        f.submit(Command::DeleteTask(f.task)).await;
        if saw_the_removal {
            f.pass_after(0).await;
            f.pass_after(30).await;
            assert!(!f.on_relay());
        } else {
            f.relay.blobs.clear();
            f.relay.collected.insert(f.relay_id());
            lose_chunks(&f.core);
        }
        f.submit(Command::Restore(f.task)).await;
        f.pass_after(30).await;
        assert!(f.lost(), "saw it: {saw_the_removal}");

        f.relay.blobs.insert(f.relay_id(), chunks);
        f.pass_after(1).await;
        assert!(!f.lost(), "asked about again, and the relay has it");
        down_pass(&f.core, &mut f.relay).await.unwrap();
        assert!(f.local());
    }
}

/// A file whose uploader is slow, on a task deleted and restored meanwhile,
/// is late and not lost: nothing was ever let go.
#[tokio::test]
async fn a_file_nobody_uploaded_yet_is_not_lost() {
    let mut f = Fixture::new().await;
    f.relay.blobs.clear();
    lose_chunks(&f.core);
    f.submit(Command::DeleteTask(f.task)).await;
    f.pass_after(0).await;
    f.submit(Command::Restore(f.task)).await;
    f.pass_after(0).await;
    assert!(!f.lost());
    assert_eq!(f.removals(), 0);
}

/// A vault that never syncs erases at launch, unless another device is in it.
/// One that has synced leaves a file its relay does not have to a session.
#[tokio::test]
async fn a_vault_with_one_device_erases_at_launch() {
    for (paired, waiting_to_upload) in [(false, false), (true, false), (false, true)] {
        let mut f = Fixture::new().await;
        if paired {
            f.pair_another();
        }
        if waiting_to_upload {
            let db = f.core.db();
            db.conn()
                .execute("UPDATE outbox SET acked_at_ms = 1", [])
                .unwrap();
            let blob = BlobRef::original(&f.att);
            queue_upload(db.conn(), f.task, &blob, &f.att.ciphertext_hash, 0).unwrap();
        }
        f.submit(Command::DetachFile(f.att.id)).await;
        for _ in 0..31 {
            f = f.relaunch_after(1).await;
            assert!(f.local());
        }
        f = f.relaunch_after(1).await;
        assert_eq!(f.local(), paired || waiting_to_upload);
    }
}

/// A file the relay has no name for exists only on the devices that attached
/// it, and no relay hears from the others. It waits as long again.
#[tokio::test]
async fn a_file_with_no_name_on_the_relay_waits_twice_as_long() {
    let mut f = Fixture::new().await;
    f.submit(Command::DetachFile(f.att.id)).await;
    f.core.note_removed_blobs().unwrap();
    f.core
        .db()
        .conn()
        .execute("UPDATE blob_removals SET relay_id = NULL", [])
        .unwrap();
    for _ in 0..60 {
        f.pass_after(1).await;
    }
    assert!(f.local() && f.relay.deletes.is_empty());
    f.pass_after(1).await;
    assert!(!f.local());
}

mod passes;
mod simulation;
