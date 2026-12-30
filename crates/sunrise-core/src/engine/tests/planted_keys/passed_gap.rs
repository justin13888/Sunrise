//! What a key is still kept from once the log of the device that made it goes on past
//! a gap (ADR-0086 §9). `core-v0.2.0` says in earlier ops, and not with the key, whom it
//! had removed and whom it sent the key to, and one of those ops may be what is missing.

use super::passed_on::{all_but_the_reason, own_meta_ops};
use super::unheard::{assert_settled, holds, rotate};
use super::*;
use crate::engine::compaction::CompactionPolicy;

/// `n` goes on past every gap, as after the wait.
fn passes_gaps(n: &mut Node) {
    let policy = CompactionPolicy {
        pass_gap_after_ms: 0,
        ..CompactionPolicy::default()
    };
    n.e.compact_op_log(&mut n.db, &policy).unwrap();
    let above: i64 =
        n.db.conn()
            .query_row(
                "SELECT count(*) FROM ops o JOIN sync_cursors c USING (stream_id, device_id)
                 WHERE o.seq > c.last_applied_seq",
                [],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(above, 0);
}

fn pass(n: &mut [Node], from: usize, to: usize) {
    let (to, from) = two(n, to, from);
    deliver(&from.e, &from.db, &to.e, &mut to.db, false);
}

/// **A removed device gets no key made after its removal, though the removal is lost.**
/// C removes Q, and the founder has everything but that and goes past the gap. A
/// certificate from Q has it send nothing. An honest device that is paired after that
/// has the key all the same, and the account goes on under one key.
#[test]
fn a_key_is_kept_from_the_device_whose_removal_is_lost_in_a_passed_gap() {
    let (c, q) = (4, 5);
    for older in [false, true] {
        for stream in [META_STREAM, PRIVATE_DOMAIN_BYTES] {
            let mut n = account(6);
            let q_id = n[q].id();
            n[c].is_older_build(older);
            n[c].revoke(q_id);
            let live = writes_under(&mut n[c], stream);
            all_but_the_reason(&mut n, c, FOUNDER);
            passes_gaps(&mut n[FOUNDER]);
            let bounded = n[FOUNDER].e.is_read_bounded(n[FOUNDER].db.conn(), &q_id);
            assert!(!bounded.unwrap());

            n[q].publish_cert();
            pass(&mut n, q, FOUNDER);
            pass(&mut n, FOUNDER, q);
            assert!(!holds(&n[q], stream, &live), "older {older}");

            let new = joiner(&mut n[FOUNDER], 9);
            n.push(new);
            let new = n.len() - 1;
            assert!(holds(&n[new], stream, &live), "older {older}");
            let task = n[new].write("of the new device");
            pass(&mut n, new, FOUNDER);
            assert!(n[FOUNDER].reads(task), "older {older}");

            // The removal comes after all.
            settle_with(&mut n, false);
            assert_settled(&mut n, &[FOUNDER, A, B, c, new], &[q]);
        }
    }
}

/// **Nobody writes under a key that a removed device may hold.** C had not heard that R
/// was removed and sent it the key it made, and that this is so is what the founder lacks.
/// The founder makes a new key, once, and everybody reads what it writes.
#[test]
fn a_key_whose_holders_are_lost_in_a_passed_gap_is_not_written_under() {
    let c = 4;
    let mut n = account(5);
    let r_id = n[R].id();
    n[c].is_older_build(true);
    n[A].revoke(r_id);
    pass(&mut n, A, FOUNDER);
    for _ in 0..4 {
        rotate(&mut n[c], PRIVATE_DOMAIN_BYTES);
    }
    let live = writes_under(&mut n[c], PRIVATE_DOMAIN_BYTES);
    let to_r = |env: &Vec<u8>| {
        let inner = decode_inner_op(&n[c].e.keychain.open_op(env).unwrap()).unwrap();
        matches!(inner, InnerOp::KeyEnvelope(p)
            if p.epoch == live.0 && p.recipient == Recipient::Device(r_id))
    };
    let (lost, arrives): (Vec<_>, Vec<_>) = own_meta_ops(&n[c]).into_iter().partition(to_r);
    assert_eq!(lost.len(), 1);
    let founder = &mut n[FOUNDER];
    for env in &arrives {
        founder.e.apply_remote_all(&mut founder.db, env).unwrap();
    }
    assert!(holds(founder, PRIVATE_DOMAIN_BYTES, &live));
    passes_gaps(founder);
    let used = writes_under(founder, PRIVATE_DOMAIN_BYTES);
    assert_eq!(used.0, live.0 + 1);
    let task = founder.write("after the removal");
    settle_with(&mut n, false);
    assert!([A, B, c].iter().all(|&i| n[i].reads(task)));
    assert!(!n[R].reads(task) && !holds(&n[R], PRIVATE_DOMAIN_BYTES, &used));
    assert_settled(&mut n, &[FOUNDER, A, B, c], &[R]);
}

/// Where the device only skipped places, as a restore does, nothing is missing, and the
/// key it made is written under.
#[test]
fn a_leap_that_was_passed_costs_no_key() {
    let c = 4;
    let mut n = account(5);
    let r_id = n[R].id();
    n[A].revoke(r_id);
    settle(&mut n);
    n[c].is_older_build(true);
    n[c].db
        .conn()
        .execute(
            "INSERT INTO own_seq_floor (stream_id, seq)
             SELECT x'', MAX(seq) + 1048576 FROM ops WHERE device_id = ?1",
            [&n[c].id()[..]],
        )
        .unwrap();
    rotate(&mut n[c], PRIVATE_DOMAIN_BYTES);
    let live = writes_under(&mut n[c], PRIVATE_DOMAIN_BYTES);
    pass(&mut n, c, FOUNDER);
    passes_gaps(&mut n[FOUNDER]);
    assert_eq!(writes_under(&mut n[FOUNDER], PRIVATE_DOMAIN_BYTES), live);
}
