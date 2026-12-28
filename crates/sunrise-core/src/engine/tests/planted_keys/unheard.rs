//! Epochs minted by a device that had not heard of a revocation, and epochs a
//! cut-off device pushes (issues #1558, #1559, #1572, #1573 and #1574,
//! ADR-0041 §Decision 4).

use super::*;

/// How many Stream keys `n` minted itself.
pub(super) fn minted(n: &Node) -> i64 {
    n.db.conn()
        .query_row(
            "SELECT count(*) FROM stream_keys WHERE source = 'local'",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

pub(super) fn rotate(n: &mut Node, stream: [u8; 16]) {
    let stream = EntityRef::new(EntityKind::Stream, stream);
    n.e.apply(&mut n.db, Command::RotateStreamKey { stream })
        .unwrap();
}

/// Whether `n` holds that key of `stream`.
pub(super) fn holds(n: &Node, stream: [u8; 16], (epoch, key): &(u32, StreamKey)) -> bool {
    n.e.keychain.stream_keys_at(&stream, *epoch).contains(key)
}

/// Every device in `honest` writes in turn. Each task is read by all of them
/// and by nobody in `cut`, on the private domain and on the vault-meta stream.
/// They end on one epoch, and one more round of writes mints nothing.
pub(super) fn assert_settled(n: &mut [Node], honest: &[usize], cut: &[usize]) {
    for round in 0..2 {
        let before: Vec<i64> = honest.iter().map(|&i| minted(&n[i])).collect();
        for &who in honest {
            let task = n[who].write("written once everyone had heard");
            let live =
                [PRIVATE_DOMAIN_BYTES, META_STREAM].map(|s| (s, writes_under(&mut n[who], s)));
            settle_with(n, false);
            for &i in honest {
                assert!(n[i].reads(task), "device {i} reads what {who} wrote");
            }
            for &i in cut {
                assert!(!n[i].reads(task), "device {i} is cut off and reads it");
                for (stream, key) in &live {
                    assert!(!holds(&n[i], *stream, key), "device {i} holds a live key");
                }
            }
        }
        let after: Vec<i64> = honest.iter().map(|&i| minted(&n[i])).collect();
        assert!(round == 0 || before == after, "the account still rotates");
    }
    for stream in [PRIVATE_DOMAIN_BYTES, META_STREAM] {
        let want = writes_under(&mut n[honest[0]], stream);
        for &i in honest {
            assert_eq!(writes_under(&mut n[i], stream), want);
        }
    }
}

/// **A Stream created by a device that had not heard is rotated by the first
/// that has** (#1558). The founder seals the new Stream's first epoch to R. A,
/// which revoked R, does not write under it, and neither does the founder once
/// it hears.
#[test]
fn an_epoch_minted_before_the_revocation_was_heard_is_not_written_under() {
    let mut n = account(4);
    let r = n[R].id();
    n[A].revoke(r);
    let made = [0x77; 16];
    let unheard = writes_under(&mut n[FOUNDER], made);
    rotate(&mut n[FOUNDER], PRIVATE_DOMAIN_BYTES);
    rotate(&mut n[FOUNDER], PRIVATE_DOMAIN_BYTES);
    settle_with(&mut n, false);
    assert!(holds(&n[R], made, &unheard));

    for who in [A, FOUNDER, B] {
        let live = writes_under(&mut n[who], made);
        settle_with(&mut n, false);
        assert!(live.0 > unheard.0);
        assert!(!holds(&n[R], made, &live), "device {who}");
        assert!([FOUNDER, A, B].iter().all(|&i| holds(&n[i], made, &live)));
    }
    assert_settled(&mut n, &[A, FOUNDER, B], &[R]);
}

/// **Two devices that revoke two others at once end on an epoch neither of
/// those holds**, and stop there. Each rotation was sealed to the device the
/// other one removed.
#[test]
fn two_revocations_at_once_settle_above_both_rotations() {
    let mut n = account(5);
    let (b, r) = (n[B].id(), n[R].id());
    n[A].revoke(r);
    n[FOUNDER].revoke(b);
    settle_with(&mut n, false);
    assert_settled(&mut n, &[A, FOUNDER, 4], &[B, R]);
}

/// **One device about to be revoked cannot place an epoch above its own
/// removal** (#1574). It tells the founder, which has not heard, that a device
/// cut off earlier holds the founder's live key. The founder mints, and seals
/// the new epoch to it, each time.
#[test]
fn an_epoch_minted_on_a_false_claim_is_not_written_under() {
    let mut n = account(4);
    let (b, r) = (n[B].id(), n[R].id());
    n[A].revoke(b);
    settle(&mut n);
    n[A].revoke(r);
    for _ in 0..5 {
        for stream in [PRIVATE_DOMAIN_BYTES, META_STREAM] {
            let (epoch, key) = writes_under(&mut n[FOUNDER], stream);
            let (r, founder) = two(&mut n, R, FOUNDER);
            plant_naming(
                r,
                founder,
                (stream, epoch),
                &key,
                vec![KeyHolder { device_id: b }],
            );
        }
        n[FOUNDER].write("written before it heard");
        let (r, founder) = two(&mut n, R, FOUNDER);
        deliver(&founder.e, &founder.db, &r.e, &mut r.db, false);
    }
    settle_with(&mut n, false);
    assert_settled(&mut n, &[A, FOUNDER], &[B, R]);
}

/// **A key planted at the leap limit strands nobody** (#1559), whether the
/// device it is sent to has heard of the revocation or not, however many of
/// them add up. What each honest device writes stays readable to the others.
#[test]
fn a_planted_epoch_does_not_cut_an_honest_device_off() {
    for heard in [true, false] {
        for climb in [1, 5] {
            let mut n = account(4);
            let r = n[R].id();
            n[A].revoke(r);
            if heard {
                settle(&mut n);
            }
            for stream in [PRIVATE_DOMAIN_BYTES, META_STREAM] {
                let top = writes_under(&mut n[FOUNDER], stream).0;
                for step in 1..=climb {
                    let key = StreamKey::from_bytes([u8::try_from(step).unwrap(); 32]);
                    let (r, founder) = two(&mut n, R, FOUNDER);
                    plant(r, founder, stream, top + step * 64, &key);
                }
                rotate(&mut n[FOUNDER], stream);
            }
            settle_with(&mut n, false);
            assert_settled(&mut n, &[FOUNDER, A, B], &[R]);
        }
    }
}

/// **No number of keys a cut-off device sends makes an honest device mint.**
#[test]
fn what_a_cut_off_device_sends_costs_no_epoch() {
    let mut n = b_and_r_revoked();
    assert_settled(&mut n, &[A, FOUNDER], &[B, R]);
    let before = (minted(&n[A]), minted(&n[FOUNDER]));
    let others: Vec<KeyHolder> = n.iter().map(|d| KeyHolder { device_id: d.id() }).collect();
    for i in 1..=40u8 {
        for stream in [PRIVATE_DOMAIN_BYTES, META_STREAM] {
            let (epoch, honest) = writes_under(&mut n[A], stream);
            let at = epoch + u32::from(i % 5) * 16;
            let (r, a) = two(&mut n, R, A);
            plant_naming(
                r,
                a,
                (stream, at),
                &ground_below(&honest, i),
                others.clone(),
            );
        }
        let task = n[A].write("written between two plants");
        settle_with(&mut n, false);
        assert!(n[FOUNDER].reads(task) && !n[R].reads(task));
    }
    assert_eq!((minted(&n[A]), minted(&n[FOUNDER])), before);
}

/// **A backfill hands over an epoch nobody cut off holds** (#1572), also where
/// the sender has written nothing under the one above.
///
/// Q is cut off by R alone, so the only epoch above the ones Q holds is R's.
/// Then R is cut off. A knows both and has not rotated the Stream since. The
/// device it takes back must not be left writing under what Q holds.
#[test]
fn a_backfill_leaves_no_recipient_under_an_epoch_a_cut_off_device_holds() {
    for older in [false, true] {
        let mut n = account(5);
        let cut = 4;
        let ids = [B, R, cut].map(|i| n[i].id());
        n[A].revoke(ids[0]);
        settle(&mut n);
        // Made after B was cut off, and held by everyone else.
        let made = [0x77; 16];
        let first = writes_under(&mut n[A], made);
        settle(&mut n);
        n[R].revoke(ids[2]);
        settle(&mut n);
        assert!(holds(&n[cut], made, &first));
        n[FOUNDER].revoke(ids[1]);
        // A hears that R is gone, and not of the epochs that came with it.
        let (founder, a) = two(&mut n, FOUNDER, A);
        for env in all_envs(&founder.db) {
            let kind: String = founder
                .db
                .conn()
                .query_row(
                    "SELECT inner_kind FROM ops WHERE envelope = ?",
                    [&env],
                    |r| r.get(0),
                )
                .unwrap();
            let own = decode_envelope(&env).unwrap().device_id == a.id();
            if kind.starts_with("device") && !own {
                a.e.apply_remote_all(&mut a.db, &env).unwrap();
            }
        }
        assert!(a.e.is_read_bounded(a.db.conn(), &ids[1]).unwrap());
        n[B].is_older_build(older);
        n[A].withdraw(ids[0]);
        let (a, b) = two(&mut n, A, B);
        deliver(&a.e, &a.db, &b.e, &mut b.db, false);
        let live = writes_under(&mut n[B], made);
        assert!(!holds(&n[cut], made, &live) && !holds(&n[R], made, &live));
        assert!(live.0 > first.0);
    }
}

/// **A backfill leaves out a Stream whose live key is damaged** (#1573), as a
/// pairing grant does: its older epochs were superseded, and the recipient
/// would write under the highest it was handed.
#[test]
fn a_backfill_leaves_out_a_stream_whose_live_key_is_damaged() {
    let mut n = b_and_r_revoked();
    let made = [0x77; 16];
    writes_under(&mut n[A], made);
    rotate(&mut n[A], made);
    damage(&mut n[A], made, 2);
    let b = n[B].id();
    n[A].withdraw(b);
    let (a, b) = two(&mut n, A, B);
    deliver(&a.e, &a.db, &b.e, &mut b.db, false);
    let held = b.held();
    assert!(held.iter().all(|(stream, _)| *stream != made));
    assert!(held
        .iter()
        .any(|(stream, _)| *stream == PRIVATE_DOMAIN_BYTES));
}

/// **What a device wrote under a planted key opens for the others once it
/// hears.** The device revokes another one meanwhile, and that revocation is
/// sealed under R's key: it must not stay closed to the account.
#[test]
fn what_was_written_under_a_planted_key_opens_once_its_writer_hears() {
    for above in [0, 3] {
        let mut n = account(6);
        let (c, q) = (4, 5);
        let (r_id, q_id) = (n[R].id(), n[q].id());
        n[A].revoke(r_id);
        for stream in [META_STREAM, PRIVATE_DOMAIN_BYTES] {
            let (live, honest) = writes_under(&mut n[c], stream);
            let (r, unaware) = two(&mut n, R, c);
            plant(r, unaware, stream, live + above, &ground_below(&honest, 9));
        }
        let task = n[c].write("under R's key");
        n[c].revoke(q_id);
        settle_with(&mut n, false);
        for who in [FOUNDER, A, B, c] {
            assert!(n[who].reads(task), "device {who}");
            let knows = n[who].e.is_read_bounded(n[who].db.conn(), &q_id);
            assert!(knows.unwrap(), "device {who}");
        }
        assert_settled(&mut n, &[FOUNDER, A, B, c], &[R, q]);
    }
}

/// **Steps only one device was told of strand it no more than others** (#1559).
/// The envelopes that carry them are sealed under a key only it holds, so the
/// others learn of them from it.
#[test]
fn a_step_the_others_cannot_read_of_does_not_cut_an_honest_device_off() {
    let mut n = account(4);
    let r = n[R].id();
    n[A].revoke(r);
    let meta = writes_under(&mut n[FOUNDER], META_STREAM).0 + 1;
    let hiding = StreamKey::from_bytes([0x40; 32]);
    let (r, founder) = two(&mut n, R, FOUNDER);
    plant(r, founder, META_STREAM, meta, &hiding);
    let top = writes_under(founder, PRIVATE_DOMAIN_BYTES).0;
    for step in 1..=3 {
        let key = StreamKey::from_bytes([u8::try_from(step).unwrap(); 32]);
        let at = (PRIVATE_DOMAIN_BYTES, top + step * 64);
        plant_under(r, founder, at, &key, Vec::new(), &(meta, hiding.clone()));
    }
    rotate(&mut n[FOUNDER], PRIVATE_DOMAIN_BYTES);
    settle_with(&mut n, false);
    assert_settled(&mut n, &[A, FOUNDER, B], &[R]);
}
