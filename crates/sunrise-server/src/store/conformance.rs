//! The checks every [`MetadataStore`] must pass, written once and run against
//! each implementation: [`Store`] in this module's tests, and a shared backend
//! in its own. Also [`Unreachable`], the backend that fails every call (or
//! every call but the account lookup), for the tests of what a caller does
//! with a failure.

use std::collections::HashMap;
use std::time::Duration;

use super::{
    Account, AccountSummary, CommittedBlob, DeclaredCursor, Device, IdentityChainPinned,
    KeyBundlePinned, MetadataError, MetadataStore, NewDevice, NewTombstone, PinnedIdentityChain,
    PinnedKeyBundle, PinnedSnapshot, Reinstatement, RetiredRecoveryBlob, SignedBy, StoreStats,
};
use super::{GrantCreated, ViewerGrant};
use crate::account_ns::account_key;
use crate::auth::Subject;
use crate::relay::{FrameHead, StreamKey};
use crate::relay_log::{Appended, DurableCaps, Replay};

mod grants;
mod pins;
mod reinstatement;

/// A backend that never answers, standing in for a shared one that lost its
/// connection.
///
/// With `resolves` set it answers exactly one call, `resolve_account`, with
/// that account and fails the rest: a connection lost after the bearer
/// resolved, which is the only way a request reaches the store calls behind
/// the bearer.
#[derive(Debug, Default)]
pub(crate) struct Unreachable {
    /// What `resolve_account` answers with; `None` fails it like the rest.
    pub(crate) resolves: Option<Account>,
}

fn down() -> MetadataError {
    MetadataError::Unavailable("connection refused".to_owned())
}

#[async_trait::async_trait]
impl MetadataStore for Unreachable {
    async fn resolve_account(
        &self,
        _: &Subject,
        _: bool,
        _: u64,
    ) -> Result<Account, MetadataError> {
        self.resolves.clone().ok_or_else(down)
    }
    async fn account_exists(&self, _: &Subject) -> Result<bool, MetadataError> {
        Err(down())
    }
    async fn account(&self, _: &str) -> Result<Option<Account>, MetadataError> {
        Err(down())
    }
    async fn set_identity(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: u64,
    ) -> Result<Account, MetadataError> {
        Err(down())
    }
    async fn recovery_blob(&self, _: &str) -> Result<Option<String>, MetadataError> {
        Err(down())
    }
    async fn replace_recovery_blob(
        &self,
        _: &str,
        _: &str,
        _: Option<&[u8]>,
        _: u64,
    ) -> Result<(), MetadataError> {
        Err(down())
    }
    async fn retired_recovery_blobs(
        &self,
        _: &str,
    ) -> Result<Vec<RetiredRecoveryBlob>, MetadataError> {
        Err(down())
    }
    async fn pin_identity_chain(
        &self,
        _: &str,
        _: &PinnedIdentityChain,
        _: Option<[u8; 32]>,
    ) -> Result<IdentityChainPinned, MetadataError> {
        Err(down())
    }
    async fn pinned_identity_chain(
        &self,
        _: &str,
    ) -> Result<Option<PinnedIdentityChain>, MetadataError> {
        Err(down())
    }
    async fn register_device(
        &self,
        _: &str,
        _: &NewDevice,
        _: u64,
    ) -> Result<Device, MetadataError> {
        Err(down())
    }
    async fn list_devices(&self, _: &str) -> Result<Vec<Device>, MetadataError> {
        Err(down())
    }
    async fn active_device_count(&self, _: &str) -> Result<u32, MetadataError> {
        Err(down())
    }
    async fn active_device(&self, _: &str, _: &str) -> Result<Option<Device>, MetadataError> {
        Err(down())
    }
    async fn revoke_device(&self, _: &str, _: &str, _: u64) -> Result<(), MetadataError> {
        Err(down())
    }
    async fn revoke_devices_by_vault_id(
        &self,
        _: &str,
        _: &str,
        _: Option<SignedBy<'_>>,
        _: u64,
    ) -> Result<usize, MetadataError> {
        Err(down())
    }
    async fn reinstate_devices_by_vault_id(
        &self,
        _: &str,
        _: &str,
        _: SignedBy<'_>,
    ) -> Result<Reinstatement, MetadataError> {
        Err(down())
    }
    async fn rename_device(&self, _: &str, _: &str, _: &str) -> Result<usize, MetadataError> {
        Err(down())
    }
    async fn touch_device(&self, _: &str, _: u64) -> Result<(), MetadataError> {
        Err(down())
    }
    async fn upsert_push_token(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: u64,
    ) -> Result<(), MetadataError> {
        Err(down())
    }
    async fn push_tokens(&self, _: &str) -> Result<Vec<(String, String)>, MetadataError> {
        Err(down())
    }
    async fn push_targets(&self, _: &str, _: &str) -> Result<Vec<(String, String)>, MetadataError> {
        Err(down())
    }
    async fn push_target(&self, _: &str, _: &str) -> Result<Option<String>, MetadataError> {
        Err(down())
    }
    async fn delete_push_token(&self, _: &str, _: &str, _: &str) -> Result<bool, MetadataError> {
        Err(down())
    }
    async fn put_delete_token(&self, _: &str, _: &[u8; 32], _: u64) -> Result<(), MetadataError> {
        Err(down())
    }
    async fn consume_delete_token(
        &self,
        _: &str,
        _: &[u8; 32],
        _: u64,
    ) -> Result<bool, MetadataError> {
        Err(down())
    }
    async fn request_account_deletion(&self, _: &str, _: u64) -> Result<u64, MetadataError> {
        Err(down())
    }
    async fn account_deletion_requested(&self, _: &str) -> Result<Option<u64>, MetadataError> {
        Err(down())
    }
    async fn accounts_due_for_erasure(&self, _: u64) -> Result<Vec<String>, MetadataError> {
        Err(down())
    }
    async fn erase_account(&self, _: &str) -> Result<bool, MetadataError> {
        Err(down())
    }
    async fn tombstone_blob(&self, _: &str, _: &NewTombstone, _: u64) -> Result<(), MetadataError> {
        Err(down())
    }
    async fn clear_tombstone(&self, _: &str, _: &[u8; 16]) -> Result<(), MetadataError> {
        Err(down())
    }
    async fn record_blob(&self, _: &CommittedBlob) -> Result<(), MetadataError> {
        Err(down())
    }
    async fn forget_blob(&self, _: &str, _: &[u8; 16]) -> Result<(), MetadataError> {
        Err(down())
    }
    async fn backfill_blobs(&self, _: &[CommittedBlob]) -> Result<u64, MetadataError> {
        Err(down())
    }
    async fn record_cursors(
        &self,
        _: &str,
        _: &[DeclaredCursor],
        _: u64,
    ) -> Result<(), MetadataError> {
        Err(down())
    }
    async fn pin_snapshot(
        &self,
        _: &str,
        _: &PinnedSnapshot,
    ) -> Result<Option<[u8; 16]>, MetadataError> {
        Err(down())
    }
    async fn pinned_snapshot(
        &self,
        _: &str,
        _: &[u8; 16],
    ) -> Result<Option<PinnedSnapshot>, MetadataError> {
        Err(down())
    }
    async fn pin_key_bundle(
        &self,
        _: &str,
        _: &PinnedKeyBundle,
        _: Option<[u8; 16]>,
    ) -> Result<KeyBundlePinned, MetadataError> {
        Err(down())
    }
    async fn pinned_key_bundle(&self, _: &str) -> Result<Option<PinnedKeyBundle>, MetadataError> {
        Err(down())
    }
    async fn create_viewer_grant(
        &self,
        _: &ViewerGrant,
        _: &[u8; 32],
        _: u64,
    ) -> Result<GrantCreated, MetadataError> {
        Err(down())
    }
    async fn claim_viewer_grant(
        &self,
        _: &[u8; 32],
        _: &str,
        _: u64,
    ) -> Result<Option<ViewerGrant>, MetadataError> {
        Err(down())
    }
    async fn viewer_grant(&self, _: &[u8; 16]) -> Result<Option<ViewerGrant>, MetadataError> {
        Err(down())
    }
    async fn viewer_grants(&self, _: &str) -> Result<Vec<ViewerGrant>, MetadataError> {
        Err(down())
    }
    async fn withdraw_viewer_grant(&self, _: &[u8; 16], _: &str) -> Result<bool, MetadataError> {
        Err(down())
    }
    async fn collectable_blobs(
        &self,
        _: u64,
        _: u64,
    ) -> Result<Vec<(String, [u8; 16])>, MetadataError> {
        Err(down())
    }
    async fn account_summaries(&self) -> Result<Vec<AccountSummary>, MetadataError> {
        Err(down())
    }
    async fn account_summary(&self, _: &str) -> Result<Option<AccountSummary>, MetadataError> {
        Err(down())
    }
    async fn device_owner(&self, _: &str) -> Result<Option<String>, MetadataError> {
        Err(down())
    }
    async fn stats(&self) -> Result<StoreStats, MetadataError> {
        Err(down())
    }
    async fn relay_append(
        &self,
        _: StreamKey,
        _: &[u8],
        _: &[FrameHead],
        _: u64,
        _: Option<&[u8; 32]>,
        _: u64,
        _: u64,
        _: DurableCaps,
    ) -> Result<Appended, MetadataError> {
        Err(down())
    }
    async fn relay_replay_after(
        &self,
        _: StreamKey,
        _: u64,
        _: &HashMap<[u8; 16], u64>,
    ) -> Result<Replay, MetadataError> {
        Err(down())
    }
    async fn relay_device_heads(
        &self,
        _: StreamKey,
    ) -> Result<HashMap<[u8; 16], u64>, MetadataError> {
        Err(down())
    }
    async fn relay_len(&self, _: StreamKey) -> Result<usize, MetadataError> {
        Err(down())
    }
    async fn ping(&self, _: Duration) -> Result<(), MetadataError> {
        Err(down())
    }
}

pub(super) const NOW: u64 = 1_704_067_200_000;
const DEV: [u8; 16] = [0x22; 16];

pub(super) fn subject(sub: &str) -> Subject {
    Subject::new("https://idp.example", sub)
}

fn new_device(nickname: &str) -> NewDevice {
    NewDevice {
        device_pub_s: format!("key-{nickname}"),
        device_pub_d: None,
        device_cert: None,
        vault_device_id: None,
        nickname: nickname.to_owned(),
        platform: "linux".to_owned(),
        app_version: None,
    }
}

fn unbounded() -> DurableCaps {
    DurableCaps {
        max_bytes: u64::MAX,
        max_age_ms: u64::MAX,
    }
}

fn head(seq: u64) -> Vec<FrameHead> {
    vec![FrameHead {
        device_id: DEV,
        max_seq: seq,
    }]
}

/// Run every check against a backend that starts empty.
pub(crate) async fn run(store: &dyn MetadataStore) {
    accounts(store).await;
    revocation_is_atomic_and_scoped(store).await;
    reinstatement::only_the_recorded_revoker_reinstates(store).await;
    reinstatement::an_unrecorded_revoke_cannot_be_reinstated(store).await;
    reinstatement::a_reinstatement_signed_before_the_revoke_changes_nothing(store).await;
    reinstatement::a_revoked_device_cannot_register_again(store).await;
    a_rename_reaches_every_active_row_of_the_key(store).await;
    relay_log_is_ordered_and_deduplicated(store).await;
    the_size_bound_evicts_oldest_first(store).await;
    the_blob_ledger_sums_what_is_readable(store).await;
    pins::one_snapshot_is_pinned_per_stream(store).await;
    pins::one_key_bundle_is_pinned_per_account(store).await;
    pins::a_key_bundle_goes_with_its_account(store).await;
    pins::one_identity_chain_is_pinned_per_account(store).await;
    pins::a_replaced_recovery_blob_leaves_a_bounded_check(store).await;
    grants::a_grant_is_claimed_once_by_another_account(store).await;
    grants::a_grant_is_listed_and_withdrawn_by_either_party(store).await;
    grants::expired_grants_do_not_count_toward_the_cap(store).await;
    grants::a_grant_goes_with_either_account(store).await;
    erasure_is_whole_and_touches_no_other_account(store).await;
    store
        .ping(Duration::from_secs(2))
        .await
        .expect("an idle backend answers its probe");
}

/// A subject resolves to one account, every time; an unknown one is refused
/// while sign-up is off, and a known one is not.
async fn accounts(store: &dyn MetadataStore) {
    assert!(matches!(
        store.resolve_account(&subject("carol"), false, NOW).await,
        Err(MetadataError::SignupDisabled)
    ));
    let a = store
        .resolve_account(&subject("carol"), true, NOW)
        .await
        .unwrap();
    let b = store
        .resolve_account(&subject("carol"), false, NOW + 1)
        .await
        .unwrap();
    assert_eq!(a.account_id, b.account_id);
    assert!(store.account_exists(&subject("carol")).await.unwrap());

    store
        .set_identity(&a.account_id, "PUB_S", "PUB_D", Some("first"), NOW)
        .await
        .unwrap();
    assert!(matches!(
        store
            .set_identity(&a.account_id, "PUB_S", "PUB_D", Some("second"), NOW)
            .await,
        Err(MetadataError::RecoveryBlobExists)
    ));
    assert_eq!(
        store.recovery_blob(&a.account_id).await.unwrap().as_deref(),
        Some("first"),
        "a refused recovery blob wrote nothing"
    );
}

/// One revoke hides the device, drops its push tokens and keeps its row as
/// revoked, together; another account cannot revoke or read it.
async fn revocation_is_atomic_and_scoped(store: &dyn MetadataStore) {
    let alice = store
        .resolve_account(&subject("alice"), true, NOW)
        .await
        .unwrap();
    let bob = store
        .resolve_account(&subject("bob"), true, NOW)
        .await
        .unwrap();
    let d = store
        .register_device(&alice.account_id, &new_device("laptop"), NOW)
        .await
        .unwrap();
    store
        .upsert_push_token(&d.device_id, "fcm", "tok", NOW)
        .await
        .unwrap();

    assert!(matches!(
        store
            .revoke_device(&bob.account_id, &d.device_id, NOW)
            .await,
        Err(MetadataError::NotFound)
    ));
    assert!(store
        .active_device(&bob.account_id, &d.device_id)
        .await
        .unwrap()
        .is_none());
    assert_eq!(
        store.push_tokens(&d.device_id).await.unwrap().len(),
        1,
        "a refused revoke dropped nothing"
    );

    store
        .revoke_device(&alice.account_id, &d.device_id, NOW + 1)
        .await
        .unwrap();
    assert!(store
        .active_device(&alice.account_id, &d.device_id)
        .await
        .unwrap()
        .is_none());
    assert_eq!(
        store.active_device_count(&alice.account_id).await.unwrap(),
        0
    );
    assert!(
        store.push_tokens(&d.device_id).await.unwrap().is_empty(),
        "a revoked device must stop being wakeable in the same unit of work"
    );
    let listed = store.list_devices(&alice.account_id).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].revoked);
    assert_eq!(listed[0].revoked_at_ms, Some(NOW + 1));
    assert!(matches!(
        store
            .revoke_device(&alice.account_id, &d.device_id, NOW + 2)
            .await,
        Err(MetadataError::NotFound)
    ));
}

/// A rename reaches every active row carrying the key on this account, and
/// nothing else: not another device, not a revoked row, not another account.
async fn a_rename_reaches_every_active_row_of_the_key(store: &dyn MetadataStore) {
    let dana = store
        .resolve_account(&subject("rename-dana"), true, NOW)
        .await
        .unwrap();
    let erin = store
        .resolve_account(&subject("rename-erin"), true, NOW)
        .await
        .unwrap();
    let account = dana.account_id.as_str();
    // Two rows for one key, a device that registered again; one of them
    // revoked; and another device beside them.
    let first = store
        .register_device(account, &new_device("phone"), NOW)
        .await
        .unwrap();
    let second = store
        .register_device(account, &new_device("phone"), NOW)
        .await
        .unwrap();
    let revoked = store
        .register_device(account, &new_device("phone"), NOW)
        .await
        .unwrap();
    store
        .revoke_device(account, &revoked.device_id, NOW)
        .await
        .unwrap();
    let other = store
        .register_device(account, &new_device("laptop"), NOW)
        .await
        .unwrap();

    assert!(
        matches!(
            store
                .rename_device(&erin.account_id, "key-phone", "Stolen")
                .await,
            Err(MetadataError::NotFound)
        ),
        "another account reaches no row"
    );
    assert_eq!(
        store
            .rename_device(account, "key-phone", "Desk Phone")
            .await
            .unwrap(),
        2
    );
    let names: HashMap<String, String> = store
        .list_devices(account)
        .await
        .unwrap()
        .into_iter()
        .map(|d| (d.device_id, d.nickname))
        .collect();
    assert_eq!(names[&first.device_id], "Desk Phone");
    assert_eq!(names[&second.device_id], "Desk Phone");
    assert_eq!(
        names[&revoked.device_id], "phone",
        "a revoked row keeps its name"
    );
    assert_eq!(names[&other.device_id], "laptop");
    assert!(matches!(
        store.rename_device(account, "key-nobody", "Ghost").await,
        Err(MetadataError::NotFound)
    ));
}

/// Frames replay in append order, channel by channel, and a duplicate batch
/// is not stored twice.
async fn relay_log_is_ordered_and_deduplicated(store: &dyn MetadataStore) {
    let key: StreamKey = ([0xa1; 16], [0x11; 16]);
    let other: StreamKey = ([0xa1; 16], [0x99; 16]);
    for seq in 1..=3u8 {
        store
            .relay_append(
                key,
                &[seq; 8],
                &head(seq.into()),
                1,
                None,
                0,
                NOW,
                unbounded(),
            )
            .await
            .unwrap();
    }
    store
        .relay_append(other, b"theirs", &head(1), 1, None, 0, NOW, unbounded())
        .await
        .unwrap();
    let (frames, gaps) = store
        .relay_replay_after(key, 0, &HashMap::new())
        .await
        .unwrap();
    assert!(gaps.is_empty());
    assert_eq!(
        frames.iter().map(|f| f.bytes[0]).collect::<Vec<_>>(),
        vec![1, 2, 3],
        "append order, and nothing of another channel"
    );
    assert!(
        frames.windows(2).all(|w| w[0].id < w[1].id),
        "frame ids rise in append order"
    );
    let (after, _) = store
        .relay_replay_after(key, frames[0].id, &HashMap::new())
        .await
        .unwrap();
    assert_eq!(
        after.len(),
        2,
        "resuming after an id skips it and what came before"
    );

    let ops_h = [7u8; 32];
    let first = store
        .relay_append(
            key,
            b"batch",
            &head(4),
            1,
            Some(&ops_h),
            9,
            NOW + 5,
            unbounded(),
        )
        .await
        .unwrap();
    let again = store
        .relay_append(
            key,
            b"batch",
            &head(4),
            1,
            Some(&ops_h),
            9,
            NOW + 6,
            unbounded(),
        )
        .await
        .unwrap();
    assert!(matches!(first, Appended::Fresh { .. }));
    assert!(
        matches!(again, Appended::Duplicate { first_seen_ms } if first_seen_ms == NOW + 5),
        "{again:?}"
    );
    assert_eq!(store.relay_len(key).await.unwrap(), 4);
}

/// The size bound evicts oldest first, a cursor behind what it evicted is
/// reported as a gap and one past it is not, and an evicted head is still a
/// head.
async fn the_size_bound_evicts_oldest_first(store: &dyn MetadataStore) {
    let bounded: StreamKey = ([0xb2; 16], [0x11; 16]);
    let caps = DurableCaps {
        max_bytes: 20,
        max_age_ms: u64::MAX,
    };
    for seq in 1..=5u8 {
        store
            .relay_append(bounded, &[seq; 8], &head(seq.into()), 1, None, 0, NOW, caps)
            .await
            .unwrap();
    }
    assert_eq!(
        store.relay_len(bounded).await.unwrap(),
        2,
        "20 bytes hold two"
    );
    let behind: HashMap<[u8; 16], u64> = [(DEV, 1)].into();
    let (frames, gaps) = store.relay_replay_after(bounded, 0, &behind).await.unwrap();
    assert_eq!(
        frames.into_iter().map(|f| f.bytes).collect::<Vec<_>>(),
        vec![vec![4; 8], vec![5; 8]],
        "oldest went first"
    );
    assert_eq!(gaps.len(), 1);
    assert_eq!(
        (gaps[0].device_id, gaps[0].cursor, gaps[0].evicted_through),
        (DEV, 1, 3)
    );
    let caught_up: HashMap<[u8; 16], u64> = [(DEV, 5)].into();
    let (frames, gaps) = store
        .relay_replay_after(bounded, 0, &caught_up)
        .await
        .unwrap();
    assert!(frames.is_empty() && gaps.is_empty());
    assert_eq!(
        store.relay_device_heads(bounded).await.unwrap().get(&DEV),
        Some(&5),
        "an evicted head is still a head"
    );
}

/// Erasing an account removes its rows and its relay frames together, and
/// leaves another account's untouched.
/// The ledger's total is the bytes of the blobs recorded and not forgotten: a
/// second record of one blob is not a second blob, a backfill adds only what
/// is missing and nothing for an account that does not exist, and erasing an
/// account takes its blobs out of the total and no one else's.
async fn the_blob_ledger_sums_what_is_readable(store: &dyn MetadataStore) {
    let bytes = || async { store.stats().await.unwrap().blob_bytes };
    let before = bytes().await;
    let frank = store
        .resolve_account(&subject("frank"), true, NOW)
        .await
        .unwrap();
    let grace = store
        .resolve_account(&subject("grace"), true, NOW)
        .await
        .unwrap();
    let blob = |account: &Account, key: u8, size_bytes| CommittedBlob {
        account_id: account.account_id.clone(),
        blob_key: [key; 16],
        size_bytes,
    };

    store.record_blob(&blob(&frank, 1, 100)).await.unwrap();
    store.record_blob(&blob(&frank, 1, 100)).await.unwrap();
    store.record_blob(&blob(&frank, 2, 20)).await.unwrap();
    store.record_blob(&blob(&grace, 1, 7)).await.unwrap();
    assert_eq!(bytes().await, before + 127, "one row per blob, per account");

    store
        .forget_blob(&frank.account_id, &[2; 16])
        .await
        .unwrap();
    store
        .forget_blob(&frank.account_id, &[2; 16])
        .await
        .unwrap();
    assert_eq!(bytes().await, before + 107, "forgotten once");

    let gone = CommittedBlob {
        account_id: "no-such-account".to_owned(),
        blob_key: [9; 16],
        size_bytes: 1_000,
    };
    let added = store
        .backfill_blobs(&[blob(&frank, 1, 100), blob(&frank, 3, 3), gone])
        .await
        .unwrap();
    assert_eq!(added, 1, "only the missing row, and none for no account");
    assert_eq!(bytes().await, before + 110);

    assert!(store.erase_account(&frank.account_id).await.unwrap());
    assert_eq!(
        bytes().await,
        before + 7,
        "erasure takes frank's and only his"
    );
    store
        .forget_blob(&grace.account_id, &[1; 16])
        .await
        .unwrap();
    assert_eq!(bytes().await, before);
}

async fn erasure_is_whole_and_touches_no_other_account(store: &dyn MetadataStore) {
    let gone = store
        .resolve_account(&subject("dave"), true, NOW)
        .await
        .unwrap();
    let kept = store
        .resolve_account(&subject("erin"), true, NOW)
        .await
        .unwrap();
    let mut channels = Vec::new();
    for account in [&gone, &kept] {
        let d = store
            .register_device(&account.account_id, &new_device("phone"), NOW)
            .await
            .unwrap();
        store
            .upsert_push_token(&d.device_id, "apns", "tok", NOW)
            .await
            .unwrap();
        let channel = (account_key(&account.account_id), [0x33; 16]);
        store
            .pin_snapshot(
                &account.account_id,
                &PinnedSnapshot {
                    stream_id: [0x33; 16],
                    blob_key: [0x44; 16],
                    size_bytes: 1,
                    published_by: None,
                    published_at_ms: NOW,
                },
            )
            .await
            .unwrap();
        store
            .relay_append(channel, b"frame", &head(1), 1, None, 0, NOW, unbounded())
            .await
            .unwrap();
        channels.push((d, channel));
    }
    store
        .request_account_deletion(&gone.account_id, NOW)
        .await
        .unwrap();
    assert_eq!(
        store.accounts_due_for_erasure(NOW).await.unwrap(),
        vec![gone.account_id.clone()]
    );

    assert!(store.erase_account(&gone.account_id).await.unwrap());
    assert!(
        !store.erase_account(&gone.account_id).await.unwrap(),
        "nothing left to erase"
    );
    assert!(store.account(&gone.account_id).await.unwrap().is_none());
    assert!(store
        .list_devices(&gone.account_id)
        .await
        .unwrap()
        .is_empty());
    assert!(store
        .push_tokens(&channels[0].0.device_id)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(store.relay_len(channels[0].1).await.unwrap(), 0);
    assert_eq!(
        store
            .pinned_snapshot(&gone.account_id, &[0x33; 16])
            .await
            .unwrap(),
        None
    );

    assert!(store.account(&kept.account_id).await.unwrap().is_some());
    assert_eq!(store.list_devices(&kept.account_id).await.unwrap().len(), 1);
    assert_eq!(
        store
            .push_tokens(&channels[1].0.device_id)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(store.relay_len(channels[1].1).await.unwrap(), 1);
    assert!(store
        .pinned_snapshot(&kept.account_id, &[0x33; 16])
        .await
        .unwrap()
        .is_some());
}

#[cfg(test)]
mod tests {
    use super::{run, Unreachable};
    use crate::store::{MetadataError, MetadataStore, Store};

    /// The SQLite store owes everything any backend owes.
    #[tokio::test]
    async fn the_sqlite_store_passes_the_conformance_suite() {
        run(&Store::open(None).unwrap()).await;
    }

    /// And a file-backed one, whose journal and pragmas differ from memory's.
    #[tokio::test]
    async fn a_file_backed_sqlite_store_passes_it_too() {
        let dir = tempfile::tempdir().unwrap();
        run(&Store::open(Some(&dir.path().join("sunrise.db"))).unwrap()).await;
    }

    /// A store failure is the typed, retryable error, and only a SQLite store
    /// offers its SQLite-only operations.
    #[tokio::test]
    async fn an_unreachable_backend_is_unavailable_and_not_sqlite() {
        let down = Unreachable::default();
        assert!(matches!(
            down.account("x").await,
            Err(MetadataError::Unavailable(_))
        ));
        assert!(down.as_sqlite().is_none());
        assert!(MetadataStore::as_sqlite(&Store::open(None).unwrap()).is_some());
    }
}
