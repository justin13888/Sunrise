//! Removing a device that holds the account's recovery key (ADR-0089 §5, issues #1645 and #1646).
//!
//! The founding device holds the identity's unwrapping key, and so does every vault
//! restored from the code. A removal that carries the successor to that key hands the
//! account to the device it removes.

use super::identity::{with_a_restored_vault, N};
use super::unheard::holds;
use super::*;

const LAPTOP: usize = FOUNDER;
const STREAMS: [[u8; 16]; 2] = [META_STREAM, PRIVATE_DOMAIN_BYTES];

/// `remover` removes `removed`, and everything `remover` wrote reaches it: the relay keeps
/// nothing back, and a build that ignores its removal reads what it can.
fn is_told_everything(n: &mut [Node], remover: usize, removed: usize) {
    let id = n[removed].id();
    n[remover].revoke(id);
    let (from, to) = two(n, remover, removed);
    for _ in 0..2 {
        deliver(&from.e, &from.db, &to.e, &mut to.db, false);
    }
}

fn it_is_shut_out(n: &mut [Node], remover: usize, removed: usize) {
    is_told_everything(n, remover, removed);
    assert_ne!(
        n[remover].e.keychain.identity_id(),
        n[removed].e.keychain.identity_id(),
        "the removed device signs as the account"
    );
    for stream in STREAMS {
        let key = writes_under(&mut n[remover], stream);
        assert!(
            !holds(&n[removed], stream, &key),
            "the removed device reads what is written after its removal"
        );
        assert!(holds(&n[remover], stream, &key));
    }
}

/// The founding device was removed from a vault restored from the code.
#[test]
fn a_restored_vault_shuts_out_the_founding_device() {
    it_is_shut_out(&mut with_a_restored_vault(), N, LAPTOP);
}

/// A vault restored from the code was removed from the founding device.
#[test]
fn the_founding_device_shuts_out_a_restored_vault() {
    it_is_shut_out(&mut with_a_restored_vault(), LAPTOP, N);
}

/// **The removed device opens no copy of the next identity in the record the relay keeps
/// of the replacements** (#1646). It is given that record and nothing else, so what it
/// can open there does not hang on a vault-meta key.
#[test]
fn the_chain_record_has_no_copy_for_the_removed_device() {
    for (remover, removed) in [(N, LAPTOP), (LAPTOP, N)] {
        let mut n = with_a_restored_vault();
        let device_id = EntityRef::new(EntityKind::Device, n[removed].id());
        let Node { e, db } = &mut n[remover];
        let reason = RevokeReason::Lost;
        let told = e
            .apply(db, Command::RevokeDevice { device_id, reason })
            .unwrap();
        let record = e.identity_chain_plan(db).unwrap().unwrap();
        let next = e.keychain.identity_id();

        let Node { e, db } = &mut n[removed];
        let _ = e.seed_identity_chain(db, &record);
        assert_ne!(e.keychain.identity_id(), next, "it opened the copy");
        assert!(told.recovery_code_retired, "the person is told");
    }
}
