//! A pinned key bundle and the keys nobody counts any more (#1639), and what a bundle
//! cannot say of its keys (#1614). ADR-0069 §2 and ADR-0041 §Decision 4.

use super::early::sent_out_of_order;
use super::identity::{decides, pin, pins, Pin};
use super::unheard::{holds, rotate};
use super::*;
use crate::key_bundle_sync::{settle as settle_pin, Decision};

const C: usize = 4;

/// What `who` pins over `pinned`, where it does.
fn replaces(n: &mut [Node], who: usize, pinned: &Pin) -> Option<Pin> {
    let judged = n[who]
        .e
        .judge_pinned_key_bundle(&n[who].db, pinned)
        .unwrap();
    let (decision, plan) = settle_pin(&plan_of(&mut n[who]), &judged, &pinned.digest);
    (decision == Decision::Replace).then(|| pin(&n[who], &plan))
}

/// A vault restored from the recovery code, with `bundle` and nothing else.
pub(super) fn restored_from(bundle: &[u8]) -> Node {
    let clock = Arc::new(FakeClock(PLMutex::new(T0)));
    let mut n = Node::new(engine_random_keys(ROOT, [9; 32], clock));
    n.e.apply_key_bundle(&mut n.db, bundle).unwrap();
    n
}

/// `to` is sent what A wrote to the vault-meta stream, where `is_sent` says so.
fn hears_of_a(n: &mut [Node], to: usize, is_sent: fn(&InnerOp) -> bool) {
    for op in super::passed_on::own_meta_ops(&n[A]) {
        let inner = n[A].e.keychain.open_op(&op).unwrap();
        if is_sent(&crate::inner_op::decode_inner_op(&inner).unwrap()) {
            let Node { e, db } = &mut n[to];
            let _ = e.apply_remote_all(db, &op);
        }
    }
}

const fn is_a_revocation(op: &InnerOp) -> bool {
    matches!(op, InnerOp::DeviceRevoke(_))
}

/// Every member's decision on `pinned`.
fn all_decide(n: &mut [Node], members: &[usize], pinned: &Pin) -> Vec<Decision> {
    members.iter().map(|who| decides(n, *who, pinned)).collect()
}

/// **A key the removed device made before its removal does not hold the pin up**, and is
/// still in what replaces it (#1639). B had pinned it, and is gone.
#[test]
fn a_pin_with_a_key_of_a_device_since_removed_is_replaced() {
    let mut n = account(5);
    rotate(&mut n[R], PRIVATE_DOMAIN_BYTES);
    let task = n[R].write("under its own key");
    let made = writes_under(&mut n[R], PRIVATE_DOMAIN_BYTES);
    settle(&mut n);
    assert!(n[A].reads(task));
    let pinned = pins(&mut n, B);
    let r_id = n[R].id();
    n[A].revoke(r_id);
    settle_with(&mut n, false);
    rotate(&mut n[C], PRIVATE_DOMAIN_BYTES);
    settle_with(&mut n, false);
    let later = writes_under(&mut n[C], PRIVATE_DOMAIN_BYTES);

    let members = [FOUNDER, A, C];
    assert_eq!(
        all_decide(&mut n, &members, &pinned),
        [Decision::Replace; 3]
    );
    let pinned = replaces(&mut n, A, &pinned).unwrap();
    assert_eq!(
        all_decide(&mut n, &members, &pinned),
        [Decision::Covered; 3],
        "and they agree on it"
    );
    let mut restored = restored_from(&pinned);
    assert!(
        holds(&restored, PRIVATE_DOMAIN_BYTES, &made),
        "to read with"
    );
    // It writes under what the account does, and not under the removed device's.
    assert_eq!(writes_under(&mut restored, PRIVATE_DOMAIN_BYTES), later);
}

/// **A pin of a device's own with a key a removed one planted is replaced by that
/// device**, though the key can be in no later bundle. The others, which cannot tell what
/// the key is, wait for it.
///
/// R is removed, and the relay kept that from B. R plants a vault-meta key with B beside
/// the live one, where a bundle carries none, or above it, where the reader would write
/// under it.
#[test]
fn whoever_pinned_a_planted_key_takes_it_out_again() {
    for (stream, above) in [
        (META_STREAM, 0),
        (META_STREAM, 40),
        (PRIVATE_DOMAIN_BYTES, 40),
    ] {
        let mut n = account(5);
        let r_id = n[R].id();
        n[A].revoke(r_id);
        for at in [FOUNDER, C] {
            let (to, from) = two(&mut n, at, A);
            deliver(&from.e, &from.db, &to.e, &mut to.db, false);
        }
        // B gets A's keys and not the revocation, as a relay can arrange it.
        let live = writes_under(&mut n[A], stream);
        hears_of_a(&mut n, B, |op| !is_a_revocation(op));
        assert!(holds(&n[B], stream, &live));
        let planted = StreamKey::from_bytes([0x5a; 32]);
        let (r, b) = two(&mut n, R, B);
        plant(r, b, stream, live.0 + above, &planted);
        let bundle = pins(&mut n, B);
        let has = |bundle: &[u8]| {
            holds(
                &restored_from(bundle),
                stream,
                &(live.0 + above, planted.clone()),
            )
        };
        assert!(has(&bundle), "B counts it");
        let (b, a) = two(&mut n, B, A);
        deliver(&a.e, &a.db, &b.e, &mut b.db, false);
        // A key made later, which the pin is to get. Another Stream, so that nothing
        // here is minted above the planted key.
        let new = [0x77; 16];
        let later = writes_under(&mut n[B], new);
        let (a, b) = two(&mut n, A, B);
        deliver(&b.e, &b.db, &a.e, &mut a.db, false);
        assert!(holds(&n[A], new, &later));
        assert_eq!(decides(&mut n, A, &bundle), Decision::Wait);
        let pinned = replaces(&mut n, B, &bundle).expect("B knows what it pinned");
        assert!(!has(&pinned), "{stream:?} {above}");
        let mut restored = restored_from(&pinned);
        assert!(holds(&restored, new, &later));
        assert_eq!(writes_under(&mut restored, stream), live);
        assert!(pinned != bundle);
        settle_with(&mut n, false);
        assert_ne!(
            decides(&mut n, A, &pinned),
            Decision::Wait,
            "nor do the others"
        );
    }
}

/// **A pin with a key this device was never sent is left in place**, whoever pinned it:
/// that can be the only copy. A device that has it replaces the pin.
#[test]
fn a_pin_with_a_key_this_device_lacks_is_kept() {
    let mut n = account(5);
    // Two devices mint one epoch at once. A is sent one of the keys, and R's beside it.
    rotate(&mut n[B], PRIVATE_DOMAIN_BYTES);
    let needed = writes_under(&mut n[B], PRIVATE_DOMAIN_BYTES);
    rotate(&mut n[R], PRIVATE_DOMAIN_BYTES);
    let (a, r) = two(&mut n, A, R);
    deliver(&r.e, &r.db, &a.e, &mut a.db, false);
    let r_id = n[R].id();
    n[A].revoke(r_id);
    let pinned = pins(&mut n, B);
    assert!(!holds(&n[A], PRIVATE_DOMAIN_BYTES, &needed));
    // A holds as many keys at that epoch as the pin has, and not the same one.
    let at = |k: &&sunrise_crypto::BundledKey| {
        k.stream_id == PRIVATE_DOMAIN_BYTES && k.epoch == needed.0
    };
    assert_eq!(plan_of(&mut n[B]).keys.iter().filter(at).count(), 1);
    assert_eq!(
        n[A].e
            .keychain
            .stream_keys_at(&PRIVATE_DOMAIN_BYTES, needed.0)
            .len(),
        1
    );

    // The same for one it is its own publisher of by name only: a vault that was put
    // back to an older copy has not every key it once pinned.
    let mut more = plan_of(&mut n[A]);
    more.keys.push(sunrise_crypto::BundledKey {
        stream_id: [0x66; 16],
        epoch: 3,
        key: StreamKey::from_bytes([3; 32]),
    });
    let ahead = pin(&n[A], &more);
    writes_under(&mut n[A], [0x77; 16]);
    assert_eq!(decides(&mut n, A, &ahead), Decision::Wait);

    let (a, b) = two(&mut n, A, B);
    deliver(&b.e, &b.db, &a.e, &mut a.db, false);
    let pinned = replaces(&mut n, A, &pinned).expect("it has the key now");
    assert!(holds(
        &restored_from(&pinned),
        PRIVATE_DOMAIN_BYTES,
        &needed
    ));
}

/// **A member that lies about which identity a key goes with takes it out of no pin.** B
/// pinned the key before, and puts it in again.
#[test]
fn a_false_identity_takes_no_key_out_of_a_pin() {
    let mut n = account(5);
    rotate(&mut n[FOUNDER], PRIVATE_DOMAIN_BYTES);
    settle(&mut n);
    let key = writes_under(&mut n[B], PRIVATE_DOMAIN_BYTES);
    let pinned = pins(&mut n, B);
    let lie = InnerOp::KeyEnvelope(KeyEnvelopePayload {
        stream_id: PRIVATE_DOMAIN_BYTES,
        epoch: key.0,
        recipient: Recipient::Device([0xdd; 16]),
        key_id: stream_key_id(&key.1),
        hpke_ciphertext: vec![0; 80],
        held_by: Vec::new(),
        after: Vec::new(),
        identity: Some([0xee; 16]),
    });
    let Node { e, db } = &mut n[R];
    db.with_tx(|tx| e.emit_control_op(tx, &lie, T0, None))
        .unwrap();
    settle(&mut n);
    assert!(!holds(
        &restored_from(&pins(&mut n, B)),
        PRIVATE_DOMAIN_BYTES,
        &key
    ));
    let later = writes_under(&mut n[B], [0x77; 16]);
    settle(&mut n);
    let pinned = replaces(&mut n, B, &pinned).expect("the later key goes in");
    let restored = restored_from(&pinned);
    assert!(holds(&restored, [0x77; 16], &later));
    assert!(holds(&restored, PRIVATE_DOMAIN_BYTES, &key));
}

/// **A removed device cannot fill a bundle.** Of what it plants below the live epoch each
/// bundle has a few.
#[test]
fn a_bundle_has_few_of_the_keys_a_removed_device_makes_up() {
    // On the vault-meta stream it has none beside a key of the account's.
    for (stream, most) in [(PRIVATE_DOMAIN_BYTES, 4), (META_STREAM, 0)] {
        let mut n = b_and_r_revoked();
        rotate(&mut n[A], stream);
        let (live, _) = writes_under(&mut n[A], stream);
        let before = plan_of(&mut n[A]).keys.len();
        for i in 0..20 {
            let (r, a) = two(&mut n, R, A);
            let key = StreamKey::from_bytes([i + 1; 32]);
            plant(r, a, stream, live - 1, &key);
        }
        assert_eq!(n[A].e.keychain.stream_keys_at(&stream, live - 1).len(), 21);
        assert_eq!(plan_of(&mut n[A]).keys.len(), before + most, "{stream:?}");
    }
}

/// **A key a device leaves out only for now stays in its pin.** The account's live key is
/// known to R, which is removed, so the next bundle has it once there is one above it.
/// Until then the pin has the only copy.
#[test]
fn a_pin_keeps_a_key_that_is_left_out_for_now() {
    let mut n = account(5);
    rotate(&mut n[B], PRIVATE_DOMAIN_BYTES);
    let live = writes_under(&mut n[B], PRIVATE_DOMAIN_BYTES);
    settle(&mut n);
    let pinned = pins(&mut n, B);
    let r_id = n[R].id();
    n[A].revoke(r_id);
    hears_of_a(&mut n, B, is_a_revocation);
    let later = writes_under(&mut n[B], [0x77; 16]);
    assert_eq!(decides(&mut n, B, &pinned), Decision::Wait);

    // It writes, and so mints.
    assert!(writes_under(&mut n[B], PRIVATE_DOMAIN_BYTES).0 > live.0);
    writes_under(&mut n[B], META_STREAM);
    let pinned = replaces(&mut n, B, &pinned).expect("it has all of them now");
    let restored = restored_from(&pinned);
    assert!(holds(&restored, PRIVATE_DOMAIN_BYTES, &live));
    assert!(holds(&restored, [0x77; 16], &later));
}

/// **A vault restored from the code answers for no key it has from the bundle alone.** Its
/// publisher was told that the keys come after a revocation it lacks, and a bundle cannot
/// say so (#1614). Nor does a device paired with that vault.
#[test]
fn a_restored_vault_leaves_its_bundles_keys_to_the_publisher() {
    let mut n = account(5);
    let live = sent_out_of_order(&mut n);
    let bundle = pins(&mut n, C);
    // The restored vault trusts the members it knows, R among them.
    let trusts = |n: &[Node], who: &mut Node| {
        for from in n {
            trust(&who.e, &mut who.db, &from.e);
        }
    };
    let mut restored = restored_from(&bundle);
    trusts(&n, &mut restored);
    let mut paired = joiner(&mut restored, 12);
    trusts(&n, &mut paired);
    let asks = |n: &mut [Node], who: &mut Node| {
        n[R].publish_cert();
        deliver(&n[R].e, &n[R].db, &who.e, &mut who.db, false);
        live.iter()
            .filter(|(_, (_, key))| super::early::sealed_to(who, key, &n[R]) > 0)
            .count()
    };
    for who in [&mut restored, &mut paired] {
        for (stream, key) in &live {
            assert!(holds(who, *stream, key));
        }
        assert_eq!(asks(&mut n, who), 0);
        // What a device that wants the keys says of them changes nothing.
        for (stream, (epoch, key)) in &live {
            let lie = InnerOp::KeyEnvelope(KeyEnvelopePayload {
                stream_id: *stream,
                epoch: *epoch,
                recipient: Recipient::Device([0xdd; 16]),
                key_id: stream_key_id(key),
                hpke_ciphertext: vec![0; 80],
                held_by: vec![KeyHolder {
                    device_id: n[R].id(),
                }],
                after: Vec::new(),
                identity: None,
            });
            let genesis = n[R].e.keychain.stream_keys_at(&META_STREAM, 1)[0].clone();
            let Node { e, db } = &mut n[R];
            db.with_tx(|tx| e.emit_control_op(tx, &lie, T0, Some(&(1, genesis))))
                .unwrap();
        }
        assert_eq!(asks(&mut n, who), 0);
    }

    // The vault writes under both. Once it removes the publisher itself there is nobody
    // to leave them to, and the members get them. R, which says that it made the keys,
    // is removed as well.
    restored.write("under the key of the bundle");
    restored.publish_cert();
    for gone in [R, C] {
        let id = n[gone].id();
        restored.revoke(id);
    }
    let sealed = live
        .iter()
        .map(|(_, (_, key))| super::early::sealed_to(&restored, key, &n[B]) > 0);
    assert_eq!(sealed.collect::<Vec<_>>(), [true, true]);
}

/// **Nor does it write under one once the identity of the bundle is replaced** to shut a
/// device out: the bundle was sealed to that identity, and so its keys were.
#[test]
fn a_restored_vault_writes_under_no_key_of_a_bundle_for_a_replaced_identity() {
    let mut n = account(3);
    let stream = [0x5a; 16];
    let old = writes_under(&mut n[A], stream);
    let bundle = pins(&mut n, A);
    let mut restored = restored_from(&bundle);
    assert_eq!(writes_under(&mut restored, stream), old);
    let shut_out = restored.e.keychain.identity_id();
    restored
        .db
        .with_tx(|tx| Keychain::set_shut_out_identities_tx(tx, &[shut_out].into()))
        .unwrap();
    assert!(writes_under(&mut restored, stream).0 > old.0);
}

/// **A pin with a key nobody counts, where another device has one of the account's, is
/// replaced by whoever pinned it.** The manifests are the same, since they only count.
#[test]
fn a_pin_with_as_many_keys_and_not_the_same_ones_is_replaced() {
    let mut n = account(5);
    let r_id = n[R].id();
    n[A].revoke(r_id);
    // A makes a key for the next epoch, and the relay keeps from B that and why.
    let made = writes_under(&mut n[A], PRIVATE_DOMAIN_BYTES);
    hears_of_a(&mut n, B, |op| {
        let is_the_key =
            matches!(op, InnerOp::KeyEnvelope(p) if p.stream_id == PRIVATE_DOMAIN_BYTES);
        !is_a_revocation(op) && !is_the_key
    });
    // R makes one for the same epoch, which B alone has and pins.
    let planted = StreamKey::from_bytes([0x5a; 32]);
    let (r, b) = two(&mut n, R, B);
    plant(r, b, PRIVATE_DOMAIN_BYTES, made.0, &planted);
    let before = plan_of(&mut n[B]);
    let bundle = pins(&mut n, B);
    hears_of_a(&mut n, B, |_| true);
    let after = plan_of(&mut n[B]);
    assert_eq!(before.manifest, after.manifest, "the counts do not tell");
    let pinned = replaces(&mut n, B, &bundle).expect("B can tell");
    let restored = restored_from(&pinned);
    assert!(holds(&restored, PRIVATE_DOMAIN_BYTES, &made));
    assert_eq!(
        decides(&mut n, B, &pinned),
        Decision::Covered,
        "and is done"
    );
    assert_ne!(decides(&mut n, A, &pinned), Decision::Wait);
}
