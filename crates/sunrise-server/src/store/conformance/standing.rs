//! A revocation told again by a device that did not make it (ADR-0086 §6), and
//! the question that comes before it.

use std::collections::HashMap;

use base64::Engine as _;

use super::{new_device, subject, unbounded, NOW};
use crate::account_ns::account_key;
use crate::op_sig::device_id_of;
use crate::op_sig::tests::{frame, op};
use crate::relay::FrameHead;
use crate::relay_log::retention::MAX_BAD_CHECKS;
use crate::relay_log::{Appended, DurableCaps};
use crate::store::{
    MetadataError, MetadataStore, NewDevice, Reinstatement, Retold, RetoldRevocation, SignedBy,
    Standing,
};
use ed25519_dalek::SigningKey;

const PHONE: &str = "01J8ZQ7X9K3M5N7P9R1T3V5W7Y";
const META: [u8; 16] = [0; 16];
const MADE: u64 = 1_800_000_000_000;

fn phone() -> NewDevice {
    NewDevice {
        vault_device_id: Some(PHONE.to_owned()),
        ..new_device("phone")
    }
}

fn laptop() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

/// "The laptop revoked the phone", by a device that has read `seen_seq` of the
/// laptop's ops.
fn told(account: &str, seen_seq: u64) -> RetoldRevocation<'static> {
    RetoldRevocation {
        vault_device_id: PHONE,
        device_pub_s: Some("key-phone"),
        revoked_by: SignedBy {
            key: "key-laptop",
            at_ms: MADE,
        },
        log: (account_key(account), META),
        maker_key: laptop().verifying_key().to_bytes(),
        by_maker: false,
        seen_seq,
    }
}

/// Append an op in `maker`'s name that `by` signed.
async fn in_log(
    store: &dyn MetadataStore,
    account: &str,
    maker: [u8; 16],
    max_seq: u64,
    by: &SigningKey,
) {
    let head = [FrameHead {
        device_id: maker,
        max_seq,
    }];
    let frame = frame(META, vec![op(META, maker, max_seq, by)]);
    let log = (account_key(account), META);
    store
        .relay_append(account, log, &frame, &head, 1, None, 0, NOW, unbounded())
        .await
        .unwrap();
}

async fn standing(store: &dyn MetadataStore, account: &str) -> Standing {
    let ids = [PHONE.to_owned()];
    store.device_standings(account, &ids).await.unwrap()[PHONE]
}

async fn account(store: &dyn MetadataStore, name: &str) -> String {
    let account = store.resolve_account(&subject(name), true, NOW).await;
    account.unwrap().account_id
}

/// Every row of the device goes, however it is named and however often it is
/// told, and only the device that made the revocation has it undone.
pub(super) async fn a_retold_revocation_is_its_makers(store: &dyn MetadataStore) {
    let account = &account(store, "retold-alice").await;
    assert_eq!(standing(store, account).await, Standing::Unknown);
    store.register_device(account, &phone(), NOW).await.unwrap();
    let unnamed = new_device("phone");
    store.register_device(account, &unnamed, NOW).await.unwrap();
    let laptop = store
        .register_device(account, &new_device("laptop"), NOW)
        .await
        .unwrap();
    assert_eq!(standing(store, account).await, Standing::Active);

    let told = told(account, 0);
    let again = store.revoke_devices_again(account, &told, NOW + 1).await;
    assert_eq!(again.unwrap(), Retold::Revoked(2));
    assert_eq!(standing(store, account).await, Standing::Revoked);
    let other = RetoldRevocation {
        revoked_by: SignedBy {
            key: "key-desktop",
            at_ms: MADE,
        },
        ..told
    };
    let again = store.revoke_devices_again(account, &other, NOW + 2).await;
    assert_eq!(again.unwrap(), Retold::Revoked(0));
    assert_eq!(store.active_device_count(account).await.unwrap(), 1);
    assert!(store
        .active_device(account, &laptop.device_id)
        .await
        .unwrap()
        .is_some());

    for (key, at_ms, want) in [
        ("key-desktop", MADE + 1_000, Reinstatement::NotRevoker),
        ("key-laptop", MADE, Reinstatement::PredatesRevocation),
        ("key-laptop", MADE + 1_000, Reinstatement::Reinstated(1)),
    ] {
        let by = SignedBy { key, at_ms };
        let answer = store.reinstate_devices_by_vault_id(account, PHONE, by);
        assert_eq!(answer.await.unwrap(), want, "{key} at {at_ms}");
    }
    assert_eq!(standing(store, account).await, Standing::Active);
}

/// The withdrawal is in the log. A device that has not read it does not undo it,
/// and one that has read as far as the log goes is believed.
pub(super) async fn an_older_revocation_does_not_undo_a_withdrawal(store: &dyn MetadataStore) {
    let account = &account(store, "retold-withdrawn").await;
    store.register_device(account, &phone(), NOW).await.unwrap();
    let maker = device_id_of(&laptop().verifying_key().to_bytes());
    let phone = SigningKey::from_bytes(&[8; 32]);
    // The phone has put one in the laptop's name between the laptop's own.
    for (seq, by) in [(5, laptop()), (1 << 40, phone)] {
        in_log(store, account, maker, seq, &by).await;
    }
    for (seen_seq, want, after) in [
        (4, Retold::Behind, Standing::Active),
        (5, Retold::Revoked(1), Standing::Revoked),
        // Refused as well where there is nothing left to do.
        (4, Retold::Behind, Standing::Revoked),
    ] {
        let told = told(account, seen_seq);
        let again = store.revoke_devices_again(account, &told, NOW + 1).await;
        assert_eq!(again.unwrap(), want);
        assert_eq!(standing(store, account).await, after);
    }
    // What another device wrote says nothing about it, nor does the log to the
    // laptop itself.
    let other = RetoldRevocation {
        maker_key: [9; 32],
        ..told(account, 0)
    };
    let own = RetoldRevocation {
        by_maker: true,
        ..told(account, 0)
    };
    for told in [other, own] {
        let again = store.revoke_devices_again(account, &told, NOW + 1).await;
        assert_eq!(again.unwrap(), Retold::Revoked(0));
    }
}

/// Have retention delete all that is in the log, by an op that no head is of.
async fn delete_the_log(store: &dyn MetadataStore, account: &str) {
    let log = (account_key(account), META);
    let caps = DurableCaps {
        max_bytes: 1,
        max_age_ms: u64::MAX,
    };
    store
        .relay_append(account, log, b"op", &[], 0, None, 0, NOW, caps)
        .await
        .unwrap();
    assert_eq!(store.relay_len(log).await.unwrap(), 1);
}

/// How far retention is said to have deleted each device's ops, to a reader that
/// has none, which is also how far the log is said to have reached.
async fn deleted(store: &dyn MetadataStore, account: &str) -> HashMap<[u8; 16], u64> {
    let log = (account_key(account), META);
    let (_, gaps) = store
        .relay_replay_after(log, 0, &HashMap::new())
        .await
        .unwrap();
    let gaps = gaps
        .into_iter()
        .map(|gap| (gap.device_id, gap.evicted_through))
        .collect();
    assert_eq!(store.relay_device_heads(log).await.unwrap(), gaps);
    gaps
}

/// Register the laptop under its real key, and return its id in the log.
async fn register_laptop(store: &dyn MetadataStore, account: &str) -> [u8; 16] {
    let public = laptop().verifying_key().to_bytes();
    let device = NewDevice {
        device_pub_s: base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(public),
        ..new_device("laptop")
    };
    store.register_device(account, &device, NOW).await.unwrap();
    device_id_of(&public)
}

/// Retention deleted the withdrawal, and what is left of it is a number. That
/// number counts whether or not the relay knew the laptop's key.
pub(super) async fn a_withdrawal_that_was_deleted_still_counts(store: &dyn MetadataStore) {
    for (name, known) in [("retold-deleted", true), ("retold-unchecked", false)] {
        let account = &account(store, name).await;
        store.register_device(account, &phone(), NOW).await.unwrap();
        let maker = device_id_of(&laptop().verifying_key().to_bytes());
        if known {
            register_laptop(store, account).await;
        }
        in_log(store, account, maker, 5, &laptop()).await;
        delete_the_log(store, account).await;
        for (seen_seq, want) in [(4, Retold::Behind), (5, Retold::Revoked(1))] {
            let told = told(account, seen_seq);
            let again = store.revoke_devices_again(account, &told, NOW + 1).await;
            assert_eq!(again.unwrap(), want, "{name}");
        }
    }
}

/// The phone put ops in the laptop's name in the log, and retention deleted them
/// with the laptop's own: one alone in its frame, and one beside an op the laptop
/// did write. Only what the laptop wrote is left.
pub(super) async fn a_forged_op_that_was_deleted_does_not_count(store: &dyn MetadataStore) {
    let account = &account(store, "retold-forged").await;
    store.register_device(account, &phone(), NOW).await.unwrap();
    let maker = register_laptop(store, account).await;
    let phone = SigningKey::from_bytes(&[8; 32]);
    in_log(store, account, maker, 1 << 40, &phone).await;
    delete_the_log(store, account).await;
    assert!(deleted(store, account).await.is_empty(), "nothing is lost");

    in_log(store, account, maker, 6, &laptop()).await;
    in_log(store, account, maker, 1 << 41, &phone).await;
    let ops = vec![
        op(META, maker, 5, &laptop()),
        op(META, maker, 1 << 42, &phone),
        // The laptop's, of another stream.
        op([4; 16], maker, 1 << 43, &laptop()),
    ];
    let head = [FrameHead {
        device_id: maker,
        max_seq: 1 << 43,
    }];
    let log = (account_key(account), META);
    store
        .relay_append(
            account,
            log,
            &frame(META, ops),
            &head,
            3,
            None,
            0,
            NOW,
            unbounded(),
        )
        .await
        .unwrap();
    delete_the_log(store, account).await;
    assert_eq!(deleted(store, account).await, [(maker, 6)].into());
    for (seen_seq, want) in [(5, Retold::Behind), (6, Retold::Revoked(1))] {
        let told = told(account, seen_seq);
        let again = store.revoke_devices_again(account, &told, NOW + 1).await;
        assert_eq!(again.unwrap(), want);
    }
}

/// A frame the relay cannot read, and an op of a device whose key it does not
/// know, may have been honest: a reader that lacks them is told so.
pub(super) async fn what_cannot_be_checked_is_still_a_gap(store: &dyn MetadataStore) {
    let account = &account(store, "retold-unread").await;
    let maker = register_laptop(store, account).await;
    in_log(store, account, [9; 16], 3, &laptop()).await;
    let head = [FrameHead {
        device_id: maker,
        max_seq: 4,
    }];
    let log = (account_key(account), META);
    store
        .relay_append(account, log, b"sealed", &head, 1, None, 0, NOW, unbounded())
        .await
        .unwrap();
    delete_the_log(store, account).await;
    let want = [(maker, 4), ([9; 16], 3)].into();
    assert_eq!(deleted(store, account).await, want);
}

/// The laptop's name is on more bad signatures than one append may read. Each
/// append leaves some, and more go where it needs the room. Its own op, the
/// oldest, counts from the first on, and no bad one ever does.
pub(super) async fn bad_signatures_are_deleted_a_part_at_a_time(store: &dyn MetadataStore) {
    let account = &account(store, "retold-junk").await;
    let maker = register_laptop(store, account).await;
    let log = (account_key(account), META);
    in_log(store, account, maker, 5, &laptop()).await;
    let phone = SigningKey::from_bytes(&[8; 32]);
    // One op over and over: what it costs to check is the same.
    let junk = op(META, maker, 1 << 40, &phone);
    let head = [FrameHead {
        device_id: maker,
        max_seq: 1 << 40,
    }];
    let n_ops = MAX_BAD_CHECKS;
    let full = frame(META, vec![junk; usize::try_from(n_ops).unwrap()]);
    for _ in 0..5 {
        store
            .relay_append(account, log, &full, &head, n_ops, None, 0, NOW, unbounded())
            .await
            .unwrap();
    }
    let caps = DurableCaps {
        max_bytes: 1,
        max_age_ms: u64::MAX,
    };
    let big = vec![0; full.len() + 1];
    // The laptop's op is a group of its own, since the frame after it is full.
    // The big one needs two of the bad frames gone. The last append also takes
    // the big one and the small ones before it.
    for (bytes, evicted) in [(&b"op"[..], 2), (b"op", 1), (&big, 2), (b"op", 4)] {
        let appended = store
            .relay_append(account, log, bytes, &[], 0, None, 0, NOW, caps)
            .await
            .unwrap();
        let Appended::Fresh { evicted: n, .. } = appended else {
            panic!("a batch with no content key is never a duplicate");
        };
        assert_eq!(n, evicted);
        let (_, gaps) = store
            .relay_replay_after(log, 0, &HashMap::new())
            .await
            .unwrap();
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0].evicted_through, 5);
    }
    assert_eq!(store.relay_len(log).await.unwrap(), 1);
    assert_eq!(deleted(store, account).await, [(maker, 5)].into());
}

/// The backup is older than the device's registration: it is kept out by its id
/// and by its key, and is let in again like any other.
pub(super) async fn a_device_the_relay_forgot_cannot_register_again(store: &dyn MetadataStore) {
    let account = &account(store, "retold-forgotten").await;
    let keyless = RetoldRevocation {
        device_pub_s: None,
        ..told(account, 0)
    };
    assert!(matches!(
        store.revoke_devices_again(account, &keyless, NOW).await,
        Err(MetadataError::NotFound)
    ));
    let told = told(account, 0);
    for _ in 0..2 {
        let again = store.revoke_devices_again(account, &told, NOW).await;
        assert_eq!(again.unwrap(), Retold::Revoked(0));
    }
    assert_eq!(store.list_devices(account).await.unwrap().len(), 1);
    assert_eq!(standing(store, account).await, Standing::Revoked);
    let other_key = NewDevice {
        device_pub_s: "key-another".to_owned(),
        ..phone()
    };
    for device in [&phone(), &new_device("phone"), &other_key] {
        assert!(matches!(
            store.register_device(account, device, NOW).await,
            Err(MetadataError::DeviceRevoked)
        ));
    }
    let by = SignedBy {
        key: "key-laptop",
        at_ms: MADE + 1_000,
    };
    let back = store.reinstate_devices_by_vault_id(account, PHONE, by);
    assert_eq!(back.await.unwrap(), Reinstatement::Reinstated(1));
    store.register_device(account, &phone(), NOW).await.unwrap();
}
