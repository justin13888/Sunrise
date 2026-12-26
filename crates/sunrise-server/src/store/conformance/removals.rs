//! The states a removed blob passes through, which both backends keep in SQL
//! of their own (`store::tombstones`).

use super::{down, new_device, subject, Unreachable, NOW};
use crate::store::{
    BlobRemoval, BlobRemovals, DeclaredCursor, MetadataError, MetadataStore, NewTombstone,
    PinnedKeyBundle, PinnedSnapshot, RemovalTerms, Replaces,
};

const DAY: u64 = 24 * 60 * 60 * 1000;
const PERIOD: u64 = 30 * DAY;
/// How long a confirmed removal still waits for a restore.
const SETTLE: u64 = 60 * 60 * 1000;
const STREAM: [u8; 16] = [0x11; 16];
const ORIGIN: [u8; 16] = [0x22; 16];
const BLOB: [u8; 16] = [0x33; 16];
/// When the period of a removal marked at [`NOW`] ends.
const END: u64 = NOW + PERIOD;

fn terms(now_ms: u64) -> RemovalTerms {
    RemovalTerms {
        now_ms,
        grace_ms: PERIOD,
        device_wait_ms: 2 * PERIOD,
        unsigned_wait_ms: PERIOD,
        settle_ms: SETTLE,
    }
}

/// `device` saying that op `seq` removed [`BLOB`], as of now.
fn ask(device: &str, seq: u64) -> NewTombstone {
    NewTombstone {
        blob_key: BLOB,
        stream_id: STREAM,
        origin_device: ORIGIN,
        seq,
        deleted_by: Some(device.to_owned()),
        removed_for_ms: 0,
        period_over: true,
    }
}

/// One account of the backend under test.
struct Account<'a> {
    store: &'a dyn MetadataStore,
    id: String,
}

impl<'a> Account<'a> {
    async fn new(store: &'a dyn MetadataStore, sub: &str) -> Self {
        let id = store
            .resolve_account(&subject(sub), true, NOW)
            .await
            .unwrap()
            .account_id;
        Self { store, id }
    }

    async fn device(&self, nickname: &str) -> String {
        self.store
            .register_device(&self.id, &new_device(nickname), NOW)
            .await
            .unwrap()
            .device_id
    }

    /// `device` in a session at `at`, having applied up to `applied_seq`.
    async fn declare(&self, device: &str, applied_seq: u64, at: u64) {
        let cursor = DeclaredCursor {
            stream_id: STREAM,
            origin_device: ORIGIN,
            applied_seq,
        };
        self.store
            .record_cursors(device, &[cursor], at)
            .await
            .unwrap();
    }

    /// Ask, and return when the period ends.
    async fn mark(&self, t: &NewTombstone, at: u64) -> u64 {
        self.store
            .mark_blob_removed(&self.id, t, &terms(at))
            .await
            .unwrap()
            .period_ends_at_ms
    }

    /// Whether a pass at `at` that waits for nothing may take the blob.
    async fn due(&self, at: u64) -> bool {
        self.store
            .collectable_blobs(at, 0)
            .await
            .unwrap()
            .contains(&(self.id.clone(), BLOB))
    }

    async fn claim(&self, at: u64, claimed_since_ms: u64) -> bool {
        self.store
            .claim_blob(&self.id, &BLOB, at, at, claimed_since_ms)
            .await
            .unwrap()
    }
}

/// The mark starts the period; nothing but a second ask, once it is over by
/// both clocks, lets the bytes go.
pub(super) async fn a_removal_is_confirmed_after_its_period(store: &dyn MetadataStore) {
    let a = Account::new(store, "removal-alone").await;
    let me = a.device("me").await;
    assert_eq!(a.mark(&ask(&me, 7), NOW).await, END);
    assert_eq!(a.mark(&ask(&me, 7), END - 1).await, END, "one period");
    assert!(
        !a.due(END + 400 * DAY).await,
        "a mark alone lets nothing go"
    );

    let early = NewTombstone {
        period_over: false,
        ..ask(&me, 7)
    };
    a.mark(&early, END).await;
    assert!(!a.due(END).await, "not over by the device's own clock");

    a.mark(&ask(&me, 7), END).await;
    assert!(!a.due(END - 1).await, "confirmed later than the cut-off");
    assert!(a.due(END).await);
}

/// What a device says has passed already is taken off the period, and only
/// ever shortens it; another removing op starts it again, unconfirmed.
pub(super) async fn a_period_runs_from_the_newest_removal(store: &dyn MetadataStore) {
    let a = Account::new(store, "removal-again").await;
    let me = a.device("me").await;
    a.mark(&ask(&me, 7), NOW).await;
    let away = NewTombstone {
        removed_for_ms: 12 * DAY,
        ..ask(&me, 7)
    };
    assert_eq!(a.mark(&away, NOW + 2 * DAY).await, END - 10 * DAY);
    assert_eq!(a.mark(&ask(&me, 7), NOW + 3 * DAY).await, END - 10 * DAY);
    a.mark(&ask(&me, 7), END).await;
    assert!(a.due(END).await);

    assert_eq!(a.mark(&ask(&me, 9), END).await, END + PERIOD);
    assert!(
        !a.due(END + 400 * DAY).await,
        "the restore between undid it"
    );
}

/// A device in use holds a blob until it has been heard from since the period
/// ended, and has the removing op. One silent for twice the period, or
/// revoked, does not.
pub(super) async fn a_removal_waits_for_every_device_in_use(store: &dyn MetadataStore) {
    let a = Account::new(store, "removal-quorum").await;
    let me = a.device("me").await;
    let peer = a.device("peer").await;
    let ask = ask(&me, 7);
    a.mark(&ask, NOW).await;
    a.declare(&me, 0, END).await;
    a.declare(&peer, 7, NOW + 20 * DAY).await;
    a.mark(&ask, END).await;
    assert!(!a.due(END).await, "it may hold a restore nobody has seen");
    a.declare(&peer, 6, END).await;
    a.mark(&ask, END).await;
    assert!(
        !a.due(END).await,
        "nor may one that has not seen the removal"
    );
    a.declare(&peer, 7, END + 1).await;
    a.mark(&ask, END + 1).await;
    assert!(a.due(END + 1).await);

    let b = Account::new(store, "removal-quorum-lost").await;
    let (me, lost, gone) = (
        b.device("me").await,
        b.device("lost").await,
        b.device("gone").await,
    );
    let ask = super::removals::ask(&me, 7);
    b.mark(&ask, NOW).await;
    b.declare(&lost, 7, NOW + 20 * DAY).await;
    b.declare(&gone, 7, NOW + 25 * DAY).await;
    b.mark(&ask, NOW + 80 * DAY).await;
    assert!(!b.due(NOW + 80 * DAY).await);
    store.revoke_device(&b.id, &gone, NOW).await.unwrap();
    b.mark(&ask, NOW + 80 * DAY).await;
    assert!(!b.due(NOW + 80 * DAY).await, "one is still inside the wait");
    b.mark(&ask, NOW + 80 * DAY + 1).await;
    assert!(b.due(NOW + 80 * DAY + 1).await);
}

/// A relay nobody signs to cannot tell who has been heard from, so it waits
/// for another period.
pub(super) async fn an_unsigned_removal_waits_longer(store: &dyn MetadataStore) {
    let a = Account::new(store, "removal-unsigned").await;
    let ask = NewTombstone {
        deleted_by: None,
        ..ask("", 7)
    };
    a.mark(&ask, NOW).await;
    a.mark(&ask, END + PERIOD - 1).await;
    assert!(!a.due(END + PERIOD).await);
    a.mark(&ask, END + PERIOD).await;
    assert!(a.due(END + PERIOD).await);
}

/// A restore calls a removal off at any point before a pass takes the blob,
/// and from then on hears that the bytes are gone. An upload waits for the
/// pass, and then starts over.
pub(super) async fn a_restore_wins_until_the_bytes_go(store: &dyn MetadataStore) {
    let a = Account::new(store, "removal-restored").await;
    let me = a.device("me").await;
    let confirm = || async {
        a.mark(&ask(&me, 7), NOW).await;
        a.mark(&ask(&me, 7), END).await;
    };
    let restore = || async { store.restore_blob(&a.id, &BLOB).await.unwrap() };
    let account = a.id.as_str();
    let admit = |since| async move { store.admit_blob(account, &BLOB, since).await.unwrap() };

    assert!(!restore().await, "never removed is not erased");
    confirm().await;
    assert!(a.due(END).await);
    assert!(!restore().await, "not too late");
    assert!(!a.claim(END, 0).await, "and no pass can take it now");
    confirm().await;
    assert!(admit(0).await);
    assert!(!a.due(END).await, "an upload calls it off as well");

    confirm().await;
    assert!(a.claim(END, 0).await);
    assert!(!a.claim(END, 0).await, "one pass at a time");
    assert!(restore().await, "too late");
    assert!(!admit(END).await, "the pass is still deleting");
    assert!(
        a.claim(END + 1, END + 1).await,
        "it died, and another goes on"
    );
    store.blob_collected(&a.id, &BLOB, END + 2).await.unwrap();
    assert!(!a.due(END + 400 * DAY).await, "collected once");
    assert!(restore().await);
    assert!(admit(END + 2).await);
    assert!(!restore().await, "here again");
}

/// Deleted again after the bytes went, a file may still be on a device that
/// kept it. That deletion has a period of its own, and waits for every device
/// like the first, before the relay says that the last copies may go.
pub(super) async fn a_collected_blob_is_removed_again_like_any_other(store: &dyn MetadataStore) {
    let a = Account::new(store, "removal-collected").await;
    let (me, peer) = (a.device("me").await, a.device("peer").await);
    a.mark(&ask(&me, 7), NOW).await;
    a.mark(&ask(&me, 7), END).await;
    assert!(a.claim(END, 0).await);
    let answer = |seq, at| {
        let (id, t) = (a.id.as_str(), ask(&me, seq));
        async move {
            let said = store.mark_blob_removed(id, &t, &terms(at)).await.unwrap();
            (said.period_ends_at_ms.saturating_sub(at), said.collected)
        }
    };
    assert_eq!(answer(7, END).await, (0, true), "going");
    assert_eq!(answer(9, END).await, (PERIOD, false), "not for that one");
    store.blob_collected(&a.id, &BLOB, END).await.unwrap();
    assert_eq!(answer(7, END).await, (0, false), "confirmed too recently");
    assert_eq!(answer(7, END + SETTLE).await, (0, true), "gone");

    a.declare(&peer, 9, END + DAY).await;
    let again = END + DAY + PERIOD;
    assert_eq!(answer(9, END + DAY).await, (PERIOD, false));
    assert_eq!(answer(9, again).await, (0, false));
    assert_eq!(
        answer(9, again + SETTLE).await,
        (0, false),
        "a peer is away"
    );
    a.declare(&peer, 9, again + SETTLE).await;
    assert_eq!(answer(9, again + SETTLE).await, (0, false), "confirmed now");
    assert_eq!(answer(9, again + 2 * SETTLE).await, (0, true));
    assert!(
        !a.due(again + 400 * DAY).await,
        "there is nothing to collect"
    );

    let restored = store.restore_blob(&a.id, &BLOB).await.unwrap();
    assert!(restored, "still known to have been erased");
    let late = again + 3 * SETTLE;
    assert_eq!(answer(9, late).await, (PERIOD, false), "called off");
}

/// A blob a stream's snapshot pin or the account's key bundle pin names is no
/// attachment, and no removal reaches it until a newer pin releases it.
pub(super) async fn a_pinned_blob_is_never_collected(store: &dyn MetadataStore) {
    let a = Account::new(store, "removal-pinned").await;
    let me = a.device("me").await;
    a.mark(&ask(&me, 7), NOW).await;
    a.mark(&ask(&me, 7), END).await;
    let snapshot = |blob_key| PinnedSnapshot {
        stream_id: STREAM,
        blob_key,
        size_bytes: 1,
        published_by: None,
        published_at_ms: NOW,
    };
    let bundle = |blob_key| PinnedKeyBundle {
        blob_key,
        size_bytes: 1,
        manifest_digest: [0; 32],
        published_by: None,
        published_at_ms: NOW,
    };
    store
        .pin_snapshot(&a.id, &snapshot(BLOB), Replaces::Anything)
        .await
        .unwrap();
    store
        .pin_key_bundle(&a.id, &bundle(BLOB), None)
        .await
        .unwrap();
    assert!(!a.due(END).await && !a.claim(END, 0).await);
    store
        .pin_snapshot(&a.id, &snapshot([0xee; 16]), Replaces::Anything)
        .await
        .unwrap();
    assert!(!a.due(END).await && !a.claim(END, 0).await);
    store
        .pin_key_bundle(&a.id, &bundle([0xee; 16]), Some(BLOB))
        .await
        .unwrap();
    assert!(a.due(END).await && a.claim(END, 0).await);
}

#[async_trait::async_trait]
impl BlobRemovals for Unreachable {
    async fn mark_blob_removed(
        &self,
        _: &str,
        _: &NewTombstone,
        _: &RemovalTerms,
    ) -> Result<BlobRemoval, MetadataError> {
        Err(down())
    }
    async fn restore_blob(&self, _: &str, _: &[u8; 16]) -> Result<bool, MetadataError> {
        Err(down())
    }
    async fn admit_blob(&self, _: &str, _: &[u8; 16], _: u64) -> Result<bool, MetadataError> {
        Err(down())
    }
    async fn claim_blob(
        &self,
        _: &str,
        _: &[u8; 16],
        _: u64,
        _: u64,
        _: u64,
    ) -> Result<bool, MetadataError> {
        Err(down())
    }
    async fn blob_collected(&self, _: &str, _: &[u8; 16], _: u64) -> Result<(), MetadataError> {
        Err(down())
    }
    async fn collectable_blobs(
        &self,
        _: u64,
        _: u64,
    ) -> Result<Vec<(String, [u8; 16])>, MetadataError> {
        Err(down())
    }
}
