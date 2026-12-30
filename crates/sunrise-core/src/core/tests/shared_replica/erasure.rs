//! What becomes of this device's copy of a file whose owner removed it (#1581).

use super::*;
use crate::blob_sync::{down_pass, up_pass};
use crate::test_support::BlobRelay;
use sunrise_domain::Attachment;
use sunrise_sync::SyncState;

const DAY: u64 = 24 * 60 * 60 * 1_000;

/// An owner that shared a Stream with a file in it, and a recipient that has
/// the file, in a `Live` session.
struct Shared {
    clock: Arc<FakeClock>,
    owner: Core,
    recipient: Core,
    stream: sunrise_id::EntityRef,
    task: sunrise_id::EntityRef,
    att: Attachment,
    relay: BlobRelay,
    /// How many of the owner's envelopes the recipient has.
    read: usize,
    _dirs: [tempfile::TempDir; 2],
}

impl Shared {
    async fn new() -> Self {
        let dirs = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let clock = Arc::new(FakeClock(PLMutex::new(T)));
        let owner = account_at(dirs[0].path(), &clock).await;
        let recipient = account_at(dirs[1].path(), &clock).await;
        let s = stream(&owner, "Garden").await;
        share_and_accept(&owner, s, &recipient, None);
        let task = task_ref(&owner, s, "plant").await;
        let att = owner
            .attach_file(task, "bed.txt".into(), "text/plain".into(), b"tomatoes")
            .await
            .unwrap();
        let relay = BlobRelay::holding(&owner, &crate::blob_cache::BlobRef::original(&att));
        let mut it = Self {
            clock,
            owner,
            recipient,
            stream: s,
            task,
            att,
            relay,
            read: 0,
            _dirs: dirs,
        };
        it.recipient.pretend_sync_state(SyncState::Live);
        it.catch_up();
        down_pass(&it.recipient, &mut it.relay).await.unwrap();
        assert!(it.is_here());
        it
    }

    /// The recipient reads what the owner wrote since the last time.
    fn catch_up(&mut self) {
        let envs = envelopes(&self.owner, self.stream);
        apply_all(
            &self.recipient,
            &self.owner,
            self.stream,
            &envs[self.read..],
        );
        self.read = envs.len();
    }

    async fn owner_does(&self, command: Command) {
        self.owner.submit(command).await.unwrap();
    }

    /// The recipient's pass over removed files, `ms` later.
    async fn pass_after(&mut self, ms: u64) {
        *self.clock.0.lock() += ms;
        up_pass(&self.recipient, &mut self.relay).await.unwrap();
    }

    /// The replica learns that a device of the owner's has two histories.
    fn fork(&self) {
        on_replica(
            &self.recipient,
            &self.owner,
            self.stream,
            "INSERT INTO fork_evidence
             SELECT stream_id, device_id, 1, 'seq', x'00', x'01', x'02', 0 FROM ops LIMIT 1",
        );
    }

    fn is_here(&self) -> bool {
        self.recipient
            .shared_blob_store((self.owner.identity_id(), *self.stream.bytes()))
            .unwrap()
            .has_all(&self.att.blob_id, self.att.chunk_count)
            .unwrap()
    }
}

/// A viewer's copy goes 30 days after the owner removed the file or its task,
/// and nothing about it is asked of a relay: it is not this account's.
#[tokio::test]
async fn a_viewers_copy_is_erased_thirty_days_after_the_owner_removed_the_file() {
    for by_task in [false, true] {
        let mut it = Shared::new().await;
        it.owner_does(if by_task {
            Command::DeleteTask(it.task)
        } else {
            Command::DetachFile(it.att.id)
        })
        .await;
        it.catch_up();
        it.pass_after(0).await;
        it.pass_after(30 * DAY - 1).await;
        assert!(it.is_here(), "by task: {by_task}");
        it.pass_after(DAY / 24).await;
        assert!(!it.is_here(), "by task: {by_task}");
        assert!(it.relay.deletes.is_empty() && it.relay.restores.is_empty());
        assert!(it
            .recipient
            .shared_blobs_awaiting_bytes(4)
            .unwrap()
            .is_empty());
    }
}

/// Restored in time it stays, and removed again it has 30 days again. Restored
/// after it went, it is downloaded again.
#[tokio::test]
async fn a_viewers_copy_of_a_restored_file_stays() {
    let mut it = Shared::new().await;
    it.owner_does(Command::DeleteTask(it.task)).await;
    it.catch_up();
    it.pass_after(20 * DAY).await;
    it.owner_does(Command::Restore(it.task)).await;
    it.catch_up();
    it.pass_after(40 * DAY).await;
    assert!(it.is_here(), "restored");

    it.owner_does(Command::DeleteTask(it.task)).await;
    it.catch_up();
    it.pass_after(29 * DAY).await;
    assert!(it.is_here(), "29 days after the second removal");
    it.pass_after(DAY).await;
    assert!(!it.is_here());

    it.owner_does(Command::Restore(it.task)).await;
    it.catch_up();
    down_pass(&it.recipient, &mut it.relay).await.unwrap();
    assert!(it.is_here());
    it.pass_after(40 * DAY).await;
    assert!(it.is_here());
}

/// Outside a `Live` session, or with an op of the share that never came, the
/// restore could be on its way.
#[tokio::test]
async fn a_replica_that_may_be_behind_erases_nothing() {
    let mut it = Shared::new().await;
    it.owner_does(Command::DeleteTask(it.task)).await;
    it.catch_up();
    it.recipient.pretend_sync_state(SyncState::CatchingUp);
    it.pass_after(31 * DAY).await;
    assert!(it.is_here(), "still catching up");
    it.recipient.pretend_sync_state(SyncState::Live);

    // One op is missing, and the one after it arrived.
    it.owner_does(Command::Restore(it.task)).await;
    task(&it.owner, it.stream, "water").await;
    let envs = envelopes(&it.owner, it.stream);
    apply_all(&it.recipient, &it.owner, it.stream, &envs[it.read + 1..]);
    it.pass_after(DAY).await;
    assert!(it.is_here(), "an op is missing");
    it.catch_up();
    it.pass_after(DAY).await;
    assert!(it.is_here(), "and it was the restore");

    // A share that ended brings no restore, however long one waits.
    it.owner_does(Command::DeleteTask(it.task)).await;
    it.catch_up();
    it.recipient
        .record_shared_grant_revoked(it.owner.identity_id(), *it.stream.bytes())
        .unwrap();
    it.pass_after(30 * DAY).await;
    assert!(!it.is_here());
}

/// The owner's device skipped places of its own, and its record goes on past them. Nothing
/// is missing there, so the copy goes when its time is over. It stays where an op of the
/// gap may be missing.
#[tokio::test]
async fn a_passed_gap_keeps_a_viewers_copy_only_where_an_op_may_be_missing() {
    for missing in [false, true] {
        let mut it = Shared::new().await;
        it.owner_does(Command::DeleteTask(it.task)).await;
        it.catch_up();
        leaps(&it.owner);
        task(&it.owner, it.stream, "above the gap").await;
        it.catch_up();
        passes_gaps(&it.owner);
        let record = owner_record(&it.owner, it.stream);
        let (owner, stream) = (it.owner.identity_id(), *it.stream.bytes());
        it.recipient
            .apply_shared_snapshot(owner, stream, &record)
            .unwrap();
        if missing {
            on_replica(
                &it.recipient,
                &it.owner,
                it.stream,
                "UPDATE chain_expected SET op_hash = zeroblob(32)",
            );
        }
        it.pass_after(0).await;
        it.pass_after(31 * DAY).await;
        assert_eq!(it.is_here(), missing);
    }
}

/// The owner's device has a second history, and this replica holds one. The
/// restore may be in the other, for as long as ops of the share arrive.
#[tokio::test]
async fn a_fork_keeps_a_viewers_copy_while_the_share_is_read() {
    let mut it = Shared::new().await;
    it.owner_does(Command::DeleteTask(it.task)).await;
    it.catch_up();
    it.fork();
    it.pass_after(31 * DAY).await;
    assert!(it.is_here(), "the share is read");
    it.recipient
        .record_shared_grant_revoked(it.owner.identity_id(), *it.stream.bytes())
        .unwrap();
    it.pass_after(DAY).await;
    assert!(!it.is_here(), "no op of it comes any more");
}

/// The locks are let go between the look and each file, and what comes in there
/// counts: a restore, or a fork that may have one.
#[tokio::test]
async fn what_arrives_between_two_steps_of_a_pass_keeps_the_copy() {
    for restored in [true, false] {
        let mut it = Shared::new().await;
        it.owner_does(Command::DeleteTask(it.task)).await;
        it.catch_up();
        it.pass_after(0).await;
        *it.clock.0.lock() += 31 * DAY;
        let key = (it.owner.identity_id(), *it.stream.bytes());
        let page = it.recipient.removed_copies(key, &mut [0; 16]).unwrap();
        let [removal] = &page.unwrap()[..] else {
            panic!("one file was removed")
        };
        let now_ms = i64::try_from(it.recipient.now_ms()).unwrap();
        assert!(removal.is_over(now_ms));
        if restored {
            it.owner_does(Command::Restore(it.task)).await;
            it.catch_up();
        } else {
            it.fork();
        }
        let store = it.recipient.shared_blob_store(key).unwrap();
        it.recipient
            .erase_removed_copy(key, &store, removal, now_ms)
            .unwrap();
        assert!(it.is_here(), "restored: {restored}");
    }
}
