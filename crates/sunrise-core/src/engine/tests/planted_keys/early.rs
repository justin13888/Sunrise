//! Epochs a relay delivers before the revocation they were minted for (#1600,
//! ADR-0041 §Decision 4). Whoever sends a key names the revocations it knew of,
//! and a device that lacks one leaves a certificate to those that do not.

use super::passed_on::pass_on_silently;
use super::unheard::{assert_settled, holds, rotate};
use super::*;
use crate::control_op::KnownRevocation;

const C: usize = 4;
const DOMAINS: [[u8; 16]; 2] = [META_STREAM, PRIVATE_DOMAIN_BYTES];

fn pass(n: &mut [Node], from: usize, to: usize) {
    let (to, from) = two(n, to, from);
    deliver(&from.e, &from.db, &to.e, &mut to.db, false);
}

/// `from` publishes its certificate again, `to` answers it, and `from` is sent the
/// answer.
fn asks(n: &mut [Node], from: usize, to: usize) {
    n[from].publish_cert();
    pass(n, from, to);
    pass(n, to, from);
}

/// Five devices. A revoked R, the founder heard and rotated, and the relay sent C
/// the founder's epochs and not A's revocation. Nothing is missing from the
/// founder's log. Returns the two epochs.
fn sent_out_of_order(n: &mut [Node]) -> Vec<([u8; 16], (u32, StreamKey))> {
    let r_id = n[R].id();
    n[A].revoke(r_id);
    pass(n, A, FOUNDER);
    for stream in DOMAINS {
        rotate(&mut n[FOUNDER], stream);
    }
    pass(n, FOUNDER, C);
    let live = DOMAINS.map(|stream| (stream, writes_under(&mut n[FOUNDER], stream)));
    for (stream, key) in &live {
        assert!(holds(&n[C], *stream, key) && !holds(&n[R], *stream, key));
    }
    let knows = n[C].e.is_read_bounded(n[C].db.conn(), &r_id).unwrap();
    assert!(!knows, "C has not heard");
    live.to_vec()
}

/// **An epoch that arrives before its revocation is not sealed to the revoked
/// device.** C reads and writes under it as before.
#[test]
fn an_epoch_sent_before_its_revocation_is_not_sealed_to_the_revoked_device() {
    let mut n = account(5);
    let live = sent_out_of_order(&mut n);
    asks(&mut n, R, C);
    for (stream, key) in &live {
        assert!(!holds(&n[R], *stream, key), "{stream:?}");
        assert_eq!(&writes_under(&mut n[C], *stream), key);
    }
    let task = n[FOUNDER].write("while C had not heard");
    let own = n[C].write("written by C");
    pass(&mut n, FOUNDER, C);
    pass(&mut n, C, R);
    assert!(n[C].reads(task) && !n[R].reads(own));
    settle_with(&mut n, false);
    assert_settled(&mut n, &[A, FOUNDER, B, C], &[R]);
}

/// **Another device waits for the key, and only as long as nobody that knows of
/// the revocation answers it.** The revocation never reaches C and the founder is
/// gone: C does not send the key. The founder does, and so does C once it has
/// heard and the device asks again.
#[test]
fn a_revocation_that_never_arrives_delays_a_new_device_and_no_more() {
    let mut n = account(5);
    let live = sent_out_of_order(&mut n);
    asks(&mut n, B, C);
    for (stream, key) in &live {
        // The founder sealed the epochs to B, and none of that arrived.
        assert!(!holds(&n[B], *stream, key));
    }
    // C has B's own copy to tell that B was served, so ask as one that was not.
    let sql = "DELETE FROM stream_key_holders WHERE holder_device_id = ?";
    let b_id = n[B].id();
    n[C].db.conn().execute(sql, [&b_id[..]]).unwrap();
    asks(&mut n, B, C);
    for (stream, key) in &live {
        assert!(!holds(&n[B], *stream, key), "C was not to answer");
    }
    pass(&mut n, A, C);
    n[C].db.conn().execute(sql, [&b_id[..]]).unwrap();
    asks(&mut n, B, C);
    for (stream, key) in &live {
        assert!(holds(&n[B], *stream, key), "C has heard");
    }

    let mut n = account(5);
    let live = sent_out_of_order(&mut n);
    pass(&mut n, FOUNDER, B);
    for (stream, key) in &live {
        assert!(holds(&n[B], *stream, key), "whoever made it answers");
    }
}

/// **A withdrawal of an earlier revocation does not stand for this one.** A took R
/// back once, which everybody heard, and revoked it again.
#[test]
fn an_earlier_withdrawal_is_not_taken_for_the_one_that_is_missing() {
    let mut n = account(5);
    let r_id = n[R].id();
    n[A].revoke(r_id);
    settle_with(&mut n, false);
    n[A].withdraw(r_id);
    settle_with(&mut n, false);
    let live = sent_out_of_order(&mut n);
    asks(&mut n, R, C);
    for (stream, key) in &live {
        assert!(!holds(&n[R], *stream, key));
    }
}

/// **Once the revocation was withdrawn, whoever knows it answers again.**
#[test]
fn a_withdrawn_revocation_keeps_no_key_back() {
    let mut n = account(5);
    let live = sent_out_of_order(&mut n);
    let r_id = n[R].id();
    n[A].withdraw(r_id);
    pass(&mut n, A, C);
    asks(&mut n, R, C);
    for (stream, key) in &live {
        assert!(holds(&n[R], *stream, key));
    }
}

/// **A device passes on what it was told.** C, which has not heard, takes B back
/// and sends it every key. B then does not answer R either.
#[test]
fn what_a_key_comes_after_travels_with_it() {
    let mut n = account(5);
    let b_id = n[B].id();
    n[C].revoke(b_id);
    settle_with(&mut n, false);
    let live = sent_out_of_order(&mut n);
    n[C].withdraw(b_id);
    pass(&mut n, C, B);
    for (stream, key) in &live {
        assert!(holds(&n[B], *stream, key));
    }
    for (_, (_, key)) in &live {
        assert_eq!(told_of(&n[B], key), 1, "by C, which only heard of it");
    }
    asks(&mut n, R, B);
    for (stream, key) in &live {
        assert!(!holds(&n[R], *stream, key));
    }
}

/// How many envelopes with `key` `from` sealed to `to`, which may not know `from`
/// and so not have taken them.
fn sealed_to(from: &Node, key: &StreamKey, to: &Node) -> i64 {
    let sql = "SELECT count(*) FROM stream_key_holders
               WHERE key_id = ? AND named_by = ? AND holder_device_id = ?";
    let (id, by, to) = (stream_key_id(key), from.id(), to.id());
    let args = [&id[..], &by[..], &to[..]];
    from.db.conn().query_row(sql, args, |r| r.get(0)).unwrap()
}

/// **A device whose sponsor had not heard answers for what its grant had**, until
/// it is sent what the key's maker wrote. A grant cannot say what a key comes after
/// (#1614).
#[test]
fn a_joiner_answers_for_a_key_its_sponsor_was_told_to_keep() {
    let mut n = account(5);
    let live = sent_out_of_order(&mut n);
    let j = joiner(&mut n[C], 9);
    n.push(j);
    let new = n.len() - 1;
    n[new].write("so that it counts the Stream as its own");
    for (stream, key) in &live {
        assert!(holds(&n[new], *stream, key));
    }
    asks(&mut n, R, new);
    for (_, (_, key)) in &live {
        assert_eq!(sealed_to(&n[new], key, &n[R]), 1);
    }

    let mut n = account(5);
    let live = sent_out_of_order(&mut n);
    let j = joiner(&mut n[C], 9);
    n.push(j);
    n[new].write("so that it counts the Stream as its own");
    pass(&mut n, FOUNDER, new);
    asks(&mut n, R, new);
    for (_, (_, key)) in &live {
        assert_eq!(sealed_to(&n[new], key, &n[R]), 0, "the founder named it");
    }
}

/// **A key nobody says this of is passed on as before.** An older build sent it.
#[test]
fn a_key_that_names_no_revocation_is_passed_on() {
    let mut n = account(5);
    let key = StreamKey::from_bytes([5; 32]);
    let stream = [0x77; 16];
    let (b, c) = two(&mut n, B, C);
    pass_on_silently(b, c, stream, 1, &key);
    asks(&mut n, A, C);
    assert!(holds(&n[A], stream, &(1, key)));
}

/// How many revocations `n` was told `key` comes after.
fn told_of(n: &Node, key: &StreamKey) -> i64 {
    let sql = "SELECT count(*) FROM stream_key_revocations WHERE key_id = ?";
    let id = stream_key_id(key);
    n.db.conn().query_row(sql, [&id[..]], |r| r.get(0)).unwrap()
}

/// **A false claim costs a device nothing its maker does not make good, and
/// nothing at all once whoever made it is cut off.** B says that the founder's
/// key comes after a revocation nobody made.
#[test]
fn a_false_claim_delays_a_key_and_no_more() {
    let mut n = account(5);
    let (epoch, key) = writes_under(&mut n[FOUNDER], PRIVATE_DOMAIN_BYTES);
    let op = InnerOp::KeyEnvelope(KeyEnvelopePayload {
        stream_id: PRIVATE_DOMAIN_BYTES,
        epoch,
        recipient: Recipient::Device([0xdd; 16]),
        key_id: stream_key_id(&key),
        hpke_ciphertext: vec![0; 80],
        held_by: Vec::new(),
        after: (0..80)
            .map(|i| KnownRevocation {
                device_id: [i; 16],
                revoked_by: [0xaa; 16],
                hlc_ms: u64::MAX,
                hlc_logical: u32::MAX,
            })
            .collect(),
    });
    let Node { e, db } = &mut n[B];
    db.with_tx(|tx| e.emit_control_op(tx, &op, T0, None))
        .unwrap();
    pass(&mut n, B, C);
    pass(&mut n, B, FOUNDER);
    assert_eq!(told_of(&n[C], &key), 64, "one envelope says no more");

    let late = |n: &mut Vec<Node>, sponsor: usize, seed| {
        let j = joiner(&mut n[sponsor], seed);
        n.push(j);
        n.len() - 1
    };
    let answers = |n: &mut [Node], who: usize, new: usize| {
        let e = &n[new].e;
        let (id, public) = (e.keychain.device_id(), e.keychain.device_dh_pub());
        pass(n, new, who);
        let Node { e, db } = &mut n[who];
        db.with_tx(|tx| {
            let sent = "DELETE FROM stream_key_holders WHERE holder_device_id = ?";
            tx.execute(sent, [&id[..]])?;
            let missing = crate::engine::oplog::BackfillScope::Missing;
            e.backfill_key_envelopes(tx, &id, &public, T0, missing)
        })
        .unwrap();
        pass(n, who, new);
        let sender = n[who].id();
        let sql = "SELECT EXISTS (SELECT 1 FROM stream_key_holders
                    WHERE key_id = ? AND holder_device_id = ?2 AND named_by = ?2)";
        let about = params![&stream_key_id(&key)[..], &sender[..]];
        let conn = n[new].db.conn();
        conn.query_row(sql, about, |r| r.get::<_, bool>(0)).unwrap()
    };
    let new = late(&mut n, A, 9);
    assert!(!answers(&mut n, C, new), "C believes B");
    assert!(answers(&mut n, FOUNDER, new), "the founder made the key");
    let b_id = n[B].id();
    n[C].revoke(b_id);
    assert!(answers(&mut n, C, new), "B is cut off");
}
