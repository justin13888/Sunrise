//! A device renaming its own relay label (issue #1401): the rows the rename
//! reaches, keyed by the signing key rather than by one relay id.

use std::collections::HashMap;

use super::{new_device, subject, NOW};
use crate::store::{MetadataError, MetadataStore};

/// A rename reaches every active row carrying the key on this account, and
/// nothing else: not another device, not a revoked row, not another account.
pub(super) async fn a_rename_reaches_every_active_row_of_the_key(store: &dyn MetadataStore) {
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
