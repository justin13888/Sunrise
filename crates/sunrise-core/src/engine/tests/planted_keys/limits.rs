//! What the rule of ADR-0041 §Decision 4 does not give, as it is today. The
//! randomized test (`adversary`) leaves each of these out and names the test
//! here. One that starts to fail is a limit that has gone, and the narrowing it
//! stands for goes with it.

use super::passed_on::{all_but_the_reason, own_meta_ops};
use super::unheard::{assert_settled, holds, minted, rotate};
use super::*;

fn pass(n: &mut [Node], from: usize, to: usize) {
    let (to, from) = two(n, to, from);
    deliver(&from.e, &from.db, &to.e, &mut to.db, false);
}

/// **A device that is itself revoked writes to the vault-meta stream where
/// another one it knows is revoked reads.** It may not mint, and stays on the
/// epoch it shares with the others.
#[test]
fn a_revoked_device_writes_where_another_one_reads() {
    let mut n = account(4);
    let (b, r) = (n[B].id(), n[R].id());
    n[A].revoke(b);
    n[A].revoke(r);
    pass(&mut n, A, B);
    let knows = |target| n[B].e.is_read_bounded(n[B].db.conn(), target).unwrap();
    assert!(knows(&b) && knows(&r));
    let live = writes_under(&mut n[B], META_STREAM);
    assert!(holds(&n[R], META_STREAM, &live));
}

/// **A key a cut-off device minted before it heard is kept back** from a device
/// that is sent the account's keys, like one it planted. Nobody else wrote under
/// it.
#[test]
fn a_key_a_cut_off_device_minted_is_kept_back() {
    let mut n = account(4);
    let (b, r) = (n[B].id(), n[R].id());
    n[A].revoke(b);
    settle(&mut n);
    n[A].revoke(r);
    rotate(&mut n[R], META_STREAM);
    let minted_by_r = writes_under(&mut n[R], META_STREAM);
    pass(&mut n, R, A);
    assert!(holds(&n[A], META_STREAM, &minted_by_r));
    n[A].withdraw(b);
    settle_with(&mut n, false);
    n[A].withdraw(b);
    settle_with(&mut n, false);
    assert!(!holds(&n[B], META_STREAM, &minted_by_r));
    assert_settled(&mut n, &[A, FOUNDER, B], &[R]);
}

/// **An epoch of an older build whose log the others cannot follow costs one
/// above it**, from the first of them to write, and no more. B wrote to the
/// vault-meta stream under a key only it and R have.
#[test]
fn an_older_build_that_lost_touch_costs_one_epoch() {
    let mut n = account(4);
    let r_id = n[R].id();
    n[B].is_older_build(true);
    let (live, _) = writes_under(&mut n[B], META_STREAM);
    let (r, b) = two(&mut n, R, B);
    plant(r, b, META_STREAM, live + 1, &StreamKey::from_bytes([7; 32]));
    n[B].publish_cert();
    n[A].revoke(r_id);
    settle_with(&mut n, false);
    n[A].write("above R's key");
    settle_with(&mut n, false);

    rotate(&mut n[B], PRIVATE_DOMAIN_BYTES);
    settle_with(&mut n, false);
    let count = |n: &[Node]| minted(&n[A]) + minted(&n[FOUNDER]);
    let before = count(&n);
    for _ in 0..2 {
        for who in [A, FOUNDER] {
            n[who].write("after B's epoch");
            settle_with(&mut n, false);
        }
    }
    assert_eq!(count(&n), before + 1);
}

/// **`core-v0.2.0` answers a certificate with an epoch whose revocation it was
/// not sent**, and so seals it to the revoked device. It reads neither the
/// revocations the epoch names (`early`) nor the hole in its maker's log
/// (`passed_on::an_epoch_whose_minter_was_not_heard_out_is_not_passed_on`). It
/// cannot be changed. Updating every device before one is removed avoids it.
///
/// That build seals what it sends under the vault-meta epoch it writes under, so
/// the revoked device opens it only where the relay held back C's vault-meta
/// epoch too.
#[test]
fn an_older_build_passes_an_epoch_on_without_its_revocation() {
    let (c, q) = (4, 5);
    for meta_epoch_arrives in [false, true] {
        let mut n = account(6);
        let q_id = n[q].id();
        n[B].is_older_build(true);
        n[c].revoke(q_id);
        let live = writes_under(&mut n[c], PRIVATE_DOMAIN_BYTES);
        if meta_epoch_arrives {
            all_but_the_reason(&mut n, c, B);
        } else {
            only_the_epochs_of(&mut n, c, B, PRIVATE_DOMAIN_BYTES);
        }
        assert!(holds(&n[B], PRIVATE_DOMAIN_BYTES, &live));
        n[q].publish_cert();
        pass(&mut n, q, B);
        pass(&mut n, B, q);
        assert_eq!(
            holds(&n[q], PRIVATE_DOMAIN_BYTES, &live),
            !meta_epoch_arrives
        );
    }
}

/// Give `to` the keys of `stream` that `minter` sent, and nothing else.
fn only_the_epochs_of(n: &mut [Node], minter: usize, to: usize, stream: [u8; 16]) {
    let sent: Vec<_> = own_meta_ops(&n[minter])
        .into_iter()
        .filter(|env| {
            let inner = decode_inner_op(&n[minter].e.keychain.open_op(env).unwrap()).unwrap();
            matches!(inner, InnerOp::KeyEnvelope(p) if p.stream_id == stream)
        })
        .collect();
    let to = &mut n[to];
    for env in &sent {
        let _ = to.e.apply_remote_all(&mut to.db, env);
    }
}

/// **A removed device can hand a key on that it never said another one has**, to a
/// device that has not heard that it is removed. A removed R, and C, which had not heard,
/// removed Q. R makes a key, gives it to Q, and names itself alone as its holder to C.
/// C knows that Q is cut off and writes under it.
///
/// Nobody but R can say that Q has the key. Where R does say so, C does not write under
/// it. Nor does C once it hears that R is cut off.
#[test]
fn a_removed_device_hands_on_a_key_and_does_not_say_so() {
    let (c, q) = (4, 5);
    for says_so in [false, true] {
        let mut n = account(6);
        let (r_id, q_id) = (n[R].id(), n[q].id());
        let key = StreamKey::from_bytes([7; 32]);
        let planted = (3, key.clone());
        let (r, to) = two(&mut n, R, q);
        plant(r, to, PRIVATE_DOMAIN_BYTES, 3, &key);
        n[A].revoke(r_id);
        n[c].revoke(q_id);
        let held_by = [R, q].map(|who| KeyHolder {
            device_id: n[who].id(),
        });
        let held_by = held_by[..=usize::from(says_so)].to_vec();
        let (r, to) = two(&mut n, R, c);
        plant_naming(r, to, (PRIVATE_DOMAIN_BYTES, 3), &key, held_by);
        assert!(!n[c].e.is_read_bounded(n[c].db.conn(), &r_id).unwrap());
        let live = writes_under(&mut n[c], PRIVATE_DOMAIN_BYTES);
        let task = n[c].write("a task");
        assert_eq!(live == planted, !says_so);

        settle_with(&mut n, false);
        assert_eq!(n[q].reads(task), !says_so);
        assert!(n[c].e.is_read_bounded(n[c].db.conn(), &r_id).unwrap());
        let task = n[c].write("once it has heard");
        settle_with(&mut n, false);
        assert!(!n[q].reads(task) && !n[R].reads(task) && n[A].reads(task));
    }
}

/// **It can do so after the write as well.** The founder writes under R's key, which
/// nobody else has. Q, which the founder knows is cut off, publishes its certificate
/// again. It reaches R, which has not heard that Q is cut off and seals the key to it.
#[test]
fn a_removed_device_hands_on_a_key_after_it_was_written_under() {
    let (c, q) = (4, 5);
    let mut n = account(6);
    let (r_id, q_id) = (n[R].id(), n[q].id());
    let key = StreamKey::from_bytes([7; 32]);
    n[A].revoke(r_id);
    let held_by = vec![KeyHolder { device_id: r_id }];
    let (r, to) = two(&mut n, R, FOUNDER);
    plant_naming(r, to, (PRIVATE_DOMAIN_BYTES, 3), &key, held_by);
    n[c].revoke(q_id);
    pass(&mut n, c, FOUNDER);
    let planted = (3, key);
    assert_eq!(writes_under(&mut n[FOUNDER], PRIVATE_DOMAIN_BYTES), planted);
    let task = n[FOUNDER].write("a task");
    assert!(!holds(&n[q], PRIVATE_DOMAIN_BYTES, &planted));

    n[q].publish_cert();
    pass(&mut n, q, R);
    pass(&mut n, R, q);
    assert!(holds(&n[q], PRIVATE_DOMAIN_BYTES, &planted));

    settle_with(&mut n, false);
    assert!(n[q].reads(task));
    let task = n[FOUNDER].write("once it has heard");
    settle_with(&mut n, false);
    assert!(!n[q].reads(task) && !n[R].reads(task) && n[A].reads(task));
}
