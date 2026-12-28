use super::*;
use crate::attach::{AttachPreview, ThumbnailImage};
use crate::blob_cache::NetworkClass;
use crate::blob_sync::up_pass;
use crate::commands::Command;
use crate::test_support::{a_task, dropped, open_stepped, BlobRelay, SteppedClock};
use std::sync::Arc;
use sunrise_domain::Attachment;

/// A vault in a `Live` session with one attached file and its thumbnail, on a
/// relay that has just been asked whether it has them.
struct Fixture {
    _dir: tempfile::TempDir,
    core: Arc<Core>,
    clock: Arc<SteppedClock>,
    relay: BlobRelay,
    att: Attachment,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (core, clock) = open_stepped(dir.path()).await;
        core.pretend_sync_state(SyncState::Live);
        let task = a_task(&core).await;
        let preview = AttachPreview {
            width: Some(10),
            height: Some(10),
            thumbnail: Some(ThumbnailImage {
                bytes: vec![0xFF, 0xD8, 0xFF, 0],
                mime_type: "image/jpeg".into(),
            }),
        };
        let att = core
            .attach_file_with(task, "a.jpg".into(), "image/jpeg".into(), b"hello", preview)
            .await
            .unwrap();
        let mut it = Self {
            relay: BlobRelay {
                clock: Some(clock.clone()),
                ..BlobRelay::default()
            },
            _dir: dir,
            core,
            clock,
            att,
        };
        it.pass().await;
        assert_eq!(it.relay.blobs.len(), 2);
        it
    }

    async fn pass(&mut self) {
        up_pass(&self.core, &mut self.relay).await.unwrap();
    }

    async fn pass_after(&mut self, ms: u64) {
        self.clock.advance(ms);
        self.pass().await;
    }

    /// The relay loses its files, and the session finds its log behind.
    fn restore_relay(&mut self) {
        self.relay.blobs.clear();
        self.relay.asked.clear();
        self.core.relay_files().ask_now();
    }

    /// The attachment as one another device made, with `devices` paired.
    fn attached_by_another(&self, devices: &[[u8; 16]]) {
        let db = self.core.db();
        for device in devices {
            db.conn()
                .execute(
                    "INSERT INTO devices (device_id, cert_blob, nickname, platform, created_at_ms)
                     VALUES (?, x'00', 'phone', 'ios', 0)",
                    [&device[..]],
                )
                .unwrap();
        }
        db.conn()
            .execute("UPDATE attachments SET lww_device = ?", [&devices[0][..]])
            .unwrap();
    }
}

#[tokio::test]
async fn a_file_the_relay_lost_is_uploaded_again() {
    let mut f = Fixture::new().await;
    let had = f.relay.blobs.clone();
    f.restore_relay();
    f.pass().await;
    assert_eq!(f.relay.blobs, had, "the file and its thumbnail");
    assert_eq!(f.core.uploads_queued().unwrap(), 0);
}

/// A relay that never seemed behind is asked once a day.
#[tokio::test]
async fn a_loss_nothing_else_showed_is_found_within_a_day() {
    let mut f = Fixture::new().await;
    f.relay.blobs.clear();
    f.relay.asked.clear();
    f.pass_after(ASK_EVERY_MS - 1).await;
    assert!(f.relay.asked.is_empty());
    assert_eq!(f.core.relay_files().next_ms(f.core.now_ms()), 1);
    f.pass_after(1).await;
    assert_eq!(f.relay.blobs.len(), 2);
}

/// Nothing is asked for a vault with no files here, nor before the session has
/// read what other devices removed.
#[tokio::test]
async fn only_what_is_here_and_live_is_asked_about() {
    let mut f = Fixture::new().await;
    f.restore_relay();
    f.core.pretend_sync_state(SyncState::CatchingUp);
    f.pass().await;
    assert!(f.relay.asked.is_empty());

    f.core.pretend_sync_state(SyncState::Live);
    f.core.submit(Command::DetachFile(f.att.id)).await.unwrap();
    f.pass().await;
    assert!(f.relay.asked.is_empty());
    assert!(f.relay.blobs.is_empty(), "a removed file stays removed");
}

/// The index says a file is whole that is not.
#[tokio::test]
async fn a_file_with_a_chunk_gone_is_not_offered() {
    let mut f = Fixture::new().await;
    f.restore_relay();
    let store = f.core.blob_store().unwrap();
    store.delete_all(&f.att.blob_id).unwrap();
    f.pass().await;
    assert_eq!(f.relay.blobs.len(), 1, "the thumbnail alone");
    assert_eq!(f.core.uploads_queued().unwrap(), 0);
}

/// Another device attached it. This one waits, finds that nobody has uploaded
/// it, and does.
#[tokio::test]
async fn the_device_that_attached_it_goes_first() {
    let mut f = Fixture::new().await;
    f.attached_by_another(&[[0xEE; 16]]);
    f.restore_relay();
    f.pass().await;
    assert!(f.relay.blobs.is_empty());
    f.pass_after(TURN_MS - 1).await;
    assert!(f.relay.blobs.is_empty());
    f.pass_after(1).await;
    assert_eq!(f.relay.blobs.len(), 2);
}

#[tokio::test]
async fn a_file_another_device_put_back_meanwhile_is_left_alone() {
    let mut f = Fixture::new().await;
    f.attached_by_another(&[[0xEE; 16]]);
    let had = f.relay.blobs.clone();
    f.restore_relay();
    f.pass().await;
    f.relay.blobs = had;
    let puts = f.relay.puts.len();
    f.pass_after(TURN_MS).await;
    assert_eq!(f.relay.puts.len(), puts);
    assert_eq!(f.core.uploads_queued().unwrap(), 0);
}

/// On a metered network the thumbnail goes, and the file waits for another one.
#[tokio::test]
async fn a_metered_network_is_not_used_for_the_file() {
    let mut f = Fixture::new().await;
    f.core.set_network_class(NetworkClass::Cellular);
    f.restore_relay();
    f.pass().await;
    assert_eq!(f.relay.blobs.len(), 1);
    f.core.set_network_class(NetworkClass::Unmetered);
    f.pass_after(HELD_BACK_MS).await;
    assert_eq!(f.relay.blobs.len(), 2);
}

/// Uploads the relay keeps refusing wait out their hour. They do not hold up what
/// the relay lost.
#[tokio::test]
async fn uploads_that_are_refused_hold_nothing_back() {
    let mut f = Fixture::new().await;
    let task = a_task(&f.core).await;
    for n in 0..MAX_UPLOADS_PER_DRAIN {
        let bytes = format!("refused {n}");
        f.core
            .attach_file(task, "b.txt".into(), "text/plain".into(), bytes.as_bytes())
            .await
            .unwrap();
    }
    let now_ms = i64::try_from(f.core.now_ms()).unwrap();
    let refused = f.core.db().conn().execute(
        "UPDATE blob_uploads SET attempts = 9, last_attempt_ms = ?1, last_error = 'BLOB_TOO_LARGE'",
        [now_ms],
    );
    assert_eq!(refused.unwrap(), MAX_UPLOADS_PER_DRAIN);
    f.restore_relay();
    f.pass().await;
    assert_eq!(f.relay.blobs.len(), 2, "the lost file and its thumbnail");
}

/// Every device has a turn of its own at a file, until the longest wait.
#[test]
fn turns_differ_by_device_and_are_bounded() {
    let devices: Vec<[u8; 16]> = (0..4).map(|n| [n; 16]).collect();
    let mut firsts = std::collections::BTreeSet::new();
    for n in 0..20 {
        let file = Held {
            blob: [n; 16],
            relay_id: [n; 16],
            by: Some(devices[0]),
            is_thumbnail: false,
        };
        let mut turns: Vec<_> = devices
            .iter()
            .map(|me| turn_ms(&file, me, &devices))
            .collect();
        assert_eq!(turns[0], 0);
        firsts.insert(turns.iter().position(|t| *t == TURN_MS));
        turns.sort_unstable();
        assert_eq!(turns, [0, TURN_MS, 2 * TURN_MS, 3 * TURN_MS]);
        let many: Vec<[u8; 16]> = (0..40).map(|n| [n; 16]).collect();
        assert!(turn_ms(&file, &[41; 16], &many) <= TURNS_MAX_MS);
    }
    assert!(firsts.len() > 1, "not the same device for every file");
}

/// A question that failed is asked again soon, and one an older relay does not
/// know a day later. The uploads of new files go on either way.
#[tokio::test]
async fn a_question_that_fails_holds_nothing_up() {
    for (refusal, wait) in [
        (dropped as fn() -> TransportError, ASK_AGAIN_MS),
        (|| TransportError::Unsupported, ASK_EVERY_MS),
    ] {
        let mut f = Fixture::new().await;
        f.restore_relay();
        f.relay.refuse_missing = Some(refusal);
        let task = a_task(&f.core).await;
        f.core
            .attach_file(task, "b.txt".into(), "text/plain".into(), b"new")
            .await
            .unwrap();
        f.pass().await;
        assert_eq!(f.relay.blobs.len(), 1, "the new one");
        assert_eq!(f.core.relay_files().next_ms(f.core.now_ms()), wait);
        f.relay.refuse_missing = None;
        f.pass_after(wait).await;
        assert_eq!(f.relay.blobs.len(), 3);
    }
}

/// The link drops between the answer and the file's own question.
#[tokio::test]
async fn a_file_keeps_its_turn_when_the_link_drops() {
    let mut f = Fixture::new().await;
    f.attached_by_another(&[[0xEE; 16]]);
    f.restore_relay();
    f.pass().await;
    f.relay.refuse_missing = Some(dropped);
    f.pass_after(TURN_MS).await;
    assert!(f.relay.blobs.is_empty());
    f.relay.refuse_missing = None;
    f.pass_after(ASK_AGAIN_MS).await;
    f.pass_after(TURN_MS).await;
    assert_eq!(f.relay.blobs.len(), 2);
}

/// A clock set back does not make it wait out the difference.
#[test]
fn a_clock_set_back_is_due() {
    let files = RelayFiles::default();
    files.ask_at(10 * ASK_EVERY_MS);
    assert!(files.is_due(0));
    assert_eq!(files.next_ms(0), 0);
}
