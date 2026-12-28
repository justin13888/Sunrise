//! A revocation told again by a device that did not make it (ADR-0086 §6), and
//! the question that comes before it.

use super::{head, new_device, subject, unbounded, DEV, NOW};
use crate::account_ns::account_key;
use crate::store::{
    MetadataError, MetadataStore, NewDevice, Reinstatement, Retold, RetoldRevocation, SignedBy,
    Standing,
};

const PHONE: &str = "01J8ZQ7X9K3M5N7P9R1T3V5W7Y";
const META: [u8; 16] = [0; 16];
const MADE: u64 = 1_800_000_000_000;

fn phone() -> NewDevice {
    NewDevice {
        vault_device_id: Some(PHONE.to_owned()),
        ..new_device("phone")
    }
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
        maker: DEV,
        seen_seq,
    }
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
    let log = (account_key(account), META);
    store
        .relay_append(log, b"op", &head(5), 1, None, 0, NOW, unbounded())
        .await
        .unwrap();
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
    // Another device's ops say nothing about this one's.
    let other = RetoldRevocation {
        maker: [9; 16],
        ..told(account, 0)
    };
    let again = store.revoke_devices_again(account, &other, NOW + 1).await;
    assert_eq!(again.unwrap(), Retold::Revoked(0));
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
