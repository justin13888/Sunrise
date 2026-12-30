//! A key that goes with an account identity this device does not know goes to nobody
//! (ADR-0041 §Decision 4, "Every place that seals a key").
//!
//! N, a vault restored from the recovery code, replaces the identity to shut the founding
//! laptop out. The relay gives C the key the replacement is sealed under and holds the
//! replacement back. It is the next op of N's, so no log has a hole that tells.

use super::asked::{asks, hears_the_last, waits, DAY_MS};
use super::counter::{asks_for_a_share, shared_at};
use super::early::sealed_to;
use super::identity::{
    hears_up_to_the_replacement, is_interrupted, of_the_replacement, pass_but,
    replaces_the_identity, with_a_restored_vault, N,
};
use super::passed_on::own_meta_ops;
use super::unheard::holds;
use super::*;
use crate::engine::tests::share_grant::{work_stream, Recipient as Person};

const LAPTOP: usize = FOUNDER;
const C: usize = B;

/// `by` removes the laptop and everybody hears. N replaces the identity, and C is sent
/// all but that. Returns the key.
fn replaced_unheard(n: &mut [Node], by: usize) -> (u32, StreamKey) {
    let laptop = n[LAPTOP].id();
    n[by].revoke(laptop);
    settle_with(n, false);
    replaces_the_identity(n);
    let (epoch, key_id) = of_the_replacement(n);
    hears_up_to_the_replacement(n, C, true);
    assert!(n[C].e.is_read_bounded(n[C].db.conn(), &laptop).unwrap());
    let at = n[C].e.keychain.stream_keys_at(&META_STREAM, epoch);
    let key = at.into_iter().find(|k| stream_key_id(k) == key_id);
    (epoch, key.expect("C was sent it"))
}

/// A device the laptop makes up, certified with the identity secret it still has.
pub(super) fn made_up(bundle: &[u8]) -> Node {
    let clock = Arc::new(FakeClock(PLMutex::new(T0)));
    let mut new = Node::new(engine_random_keys(ROOT, [77; 32], clock));
    new.e.apply_key_bundle(&mut new.db, bundle).unwrap();
    new.e.publish_device_cert(&mut new.db).unwrap();
    new
}

/// **Not to a new device the laptop certifies**: not for its certificate, and not when it
/// asks.
#[test]
fn a_device_made_up_by_a_shut_out_one_gets_no_later_key() {
    let mut n = with_a_restored_vault();
    let plan = plan_of(&mut n[LAPTOP]);
    let bundle = n[LAPTOP].e.seal_key_bundle(&plan).unwrap();
    let key = replaced_unheard(&mut n, A);
    let mut new = made_up(&bundle);
    let c = &mut n[C];
    deliver(&new.e, &new.db, &c.e, &mut c.db, false);
    let sql = "SELECT count(*) FROM devices WHERE device_id = ?";
    let id = new.id();
    let trusted: i64 = (c.db.conn())
        .query_row(sql, [&id[..]], |r| r.get(0))
        .unwrap();
    assert_eq!(trusted, 1, "C takes it for a member");
    assert_eq!(sealed_to(c, &key.1, &new), 0, "for its certificate");
    assert_eq!(asks(&mut new, &[(META_STREAM, key.0)]), 1);
    let request = last_meta_op(&new);
    c.e.apply_remote_all(&mut c.db, &request).unwrap();
    assert_eq!(sealed_to(c, &key.1, &new), 0, "for its request");
}

/// **Nor to the laptop once C takes its own removal of it back.** Had C heard, the laptop
/// would have to be paired again.
#[test]
fn a_withdrawal_sends_no_key_of_an_identity_not_heard_of() {
    let mut n = with_a_restored_vault();
    let key = replaced_unheard(&mut n, C);
    let laptop = n[LAPTOP].id();
    n[C].withdraw(laptop);
    assert!(!n[C].e.is_read_bounded(n[C].db.conn(), &laptop).unwrap());
    assert_eq!(sealed_to(&n[C], &key.1, &n[LAPTOP]), 0);
}

/// **Nor to a share of whoever has the old code.** They restore a vault from it, share a
/// Stream with an account of their own and ask for the later key. The founding device can
/// sign for the account, and has not heard that N retired the code.
#[test]
fn whoever_has_the_old_code_has_no_later_key_sealed_to_a_share() {
    let mut n = with_a_restored_vault();
    let Node { e, db } = &mut n[LAPTOP];
    let stream = work_stream(e, db);
    let first = writes_under(&mut n[LAPTOP], *stream.bytes());
    settle_with(&mut n, false);
    let plan = plan_of(&mut n[LAPTOP]);
    let bundle = n[LAPTOP].e.seal_key_bundle(&plan).unwrap();
    let mut new = made_up(&bundle);
    trust(&new.e, &mut new.db, &n[LAPTOP].e);
    deliver(&n[LAPTOP].e, &n[LAPTOP].db, &new.e, &mut new.db, false);
    let own = Person::new(0x31);
    let Node { e, db } = &mut new;
    e.share_stream(db, stream, &own.person(), own.dh.public_bytes(), None)
        .unwrap();

    replaces_the_identity(&mut n);
    let (epoch, key) = writes_under(&mut n[N], *stream.bytes());
    assert!(epoch > first.0);
    pass_but(&mut n, LAPTOP, &["identity.transition"]);
    asks_for_a_share(&mut new, stream, (epoch, &key), &own);
    let by = &mut n[LAPTOP];
    deliver(&new.e, &new.db, &by.e, &mut by.db, false);
    assert!(holds(by, *stream.bytes(), &(epoch, key)));
    assert_eq!(by.e.stream_shares(&by.db, stream).unwrap().len(), 1);
    assert!(!shared_at(by).contains(&epoch));
}

/// **An honest member that waits for the key gets it.** The relay dropped its copy, and N
/// is off. A does not give it the key while it has not heard, and does when it has.
#[test]
fn a_member_that_waits_is_answered_once_the_sender_has_heard() {
    let mut n = with_a_restored_vault();
    let laptop = n[LAPTOP].id();
    n[A].revoke(laptop);
    settle_with(&mut n, false);
    replaces_the_identity(&mut n);
    let (epoch, key_id) = of_the_replacement(&n);
    hears_up_to_the_replacement(&mut n, A, true);
    let at = [(META_STREAM, epoch)];
    let key = n[A].e.keychain.stream_keys_at(&META_STREAM, epoch)[0].clone();
    assert_eq!(stream_key_id(&key), key_id);
    assert_eq!(asks(&mut n[C], &at), 1);
    hears_the_last(&mut n, C, A);
    n[C].publish_cert();
    hears_the_last(&mut n, C, A);
    assert_eq!(sealed_to(&n[A], &key, &n[C]), 0);

    pass_but(&mut n, A, &[]);
    assert_eq!(n[A].e.keychain.identity_id(), n[N].e.keychain.identity_id());
    // What it was not given does not count against it.
    waits(&n[C], DAY_MS);
    assert_eq!(asks(&mut n[C], &at), 1);
    let before = own_meta_ops(&n[A]).len();
    hears_the_last(&mut n, C, A);
    assert_eq!(sealed_to(&n[A], &key, &n[C]), 1);
    for op in own_meta_ops(&n[A]).split_off(before) {
        let Node { e, db } = &mut n[C];
        e.apply_remote_all(db, &op).unwrap();
    }
    assert!(holds(&n[C], META_STREAM, &(epoch, key)));
    // It opens the replacement with that, and is of the new identity.
    pass_but(&mut n, C, &["key.envelope"]);
    assert_eq!(n[C].e.keychain.identity_id(), n[N].e.keychain.identity_id());
}

/// **Also where N is lost before it replaces the identity.** Who removes N gives the key to
/// whoever asks, and the account writes under a new one.
#[test]
fn a_member_that_waits_is_answered_once_a_lost_maker_is_removed() {
    let mut n = with_a_restored_vault();
    let key = is_interrupted(&mut n);
    let (a, restored) = two(&mut n, A, N);
    deliver(&restored.e, &restored.db, &a.e, &mut a.db, false);
    let at = [(META_STREAM, key.0)];
    assert_eq!(asks(&mut n[C], &at), 1);
    hears_the_last(&mut n, C, A);
    assert_eq!(sealed_to(&n[A], &key.1, &n[C]), 0);

    let maker = n[N].id();
    n[A].revoke(maker);
    let live = writes_under(&mut n[A], META_STREAM);
    assert!(live.0 > key.0);
    waits(&n[C], DAY_MS);
    assert_eq!(asks(&mut n[C], &at), 1);
    hears_the_last(&mut n, C, A);
    let (c, a) = two(&mut n, C, A);
    deliver(&a.e, &a.db, &c.e, &mut c.db, false);
    assert!(holds(&n[C], META_STREAM, &key), "to read with");
    assert_eq!(writes_under(&mut n[C], META_STREAM), live);
}
