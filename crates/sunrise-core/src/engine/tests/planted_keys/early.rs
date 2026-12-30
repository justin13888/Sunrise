//! Epochs a relay delivers before the revocation they were minted for (#1600,
//! ADR-0041 §Decision 4). Whoever sends a key names the revocations it knew of,
//! and a device that lacks one leaves a certificate to those that do not.

use super::passed_on::{own_meta_ops, pass_on_silently};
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
pub(super) fn sent_out_of_order(n: &mut [Node]) -> Vec<([u8; 16], (u32, StreamKey))> {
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
pub(super) fn sealed_to(from: &Node, key: &StreamKey, to: &Node) -> usize {
    let sealed = own_meta_ops(from).into_iter().filter(|op| {
        let inner = from.e.keychain.open_op(op).unwrap();
        matches!(
            crate::inner_op::decode_inner_op(&inner),
            Ok(InnerOp::KeyEnvelope(p))
                if p.recipient == Recipient::Device(to.id()) && p.key_id == stream_key_id(key)
        )
    });
    sealed.count()
}

/// **A device keeps what its sponsor was told to keep**, though it was sent nothing
/// but its grant (#1614). It reads and writes under the key all the same, and answers
/// once it has heard of the revocation.
#[test]
fn a_joiner_keeps_a_key_its_sponsor_was_told_to_keep() {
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
        assert_eq!(sealed_to(&n[new], key, &n[R]), 0);
    }
    for (stream, key) in &live {
        assert_eq!(&writes_under(&mut n[new], *stream), key);
    }
    let b_id = n[B].id();
    let sql = "DELETE FROM stream_key_holders WHERE holder_device_id = ?";
    n[new].db.conn().execute(sql, [&b_id[..]]).unwrap();
    asks(&mut n, B, new);
    for (_, (_, key)) in &live {
        assert_eq!(sealed_to(&n[new], key, &n[B]), 0, "not before it has heard");
    }
    pass(&mut n, A, new);
    asks(&mut n, B, new);
    for (_, (_, key)) in &live {
        assert_eq!(sealed_to(&n[new], key, &n[B]), 1, "it has heard");
    }

    // A grant says it again of the keys a joiner had from one.
    let mut n = account(5);
    let live = sent_out_of_order(&mut n);
    let mut first = joiner(&mut n[C], 9);
    let second = joiner(&mut first, 10);
    n.push(second);
    asks(&mut n, R, new);
    for (_, (_, key)) in &live {
        assert_eq!(told_of(&n[new], key), 1);
        assert_eq!(sealed_to(&n[new], key, &n[R]), 0);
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
                by_identity: false,
            })
            .collect(),
        identity: None,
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

/// `n` says what `key` comes after and which identity it goes with, to nobody in
/// particular.
pub(super) fn names_for(
    n: &mut Node,
    (epoch, key): &(u32, StreamKey),
    after: Vec<KnownRevocation>,
    identity: Option<[u8; 16]>,
) {
    let op = InnerOp::KeyEnvelope(KeyEnvelopePayload {
        stream_id: PRIVATE_DOMAIN_BYTES,
        epoch: *epoch,
        recipient: Recipient::Device([0xdd; 16]),
        key_id: stream_key_id(key),
        hpke_ciphertext: vec![0; 80],
        held_by: Vec::new(),
        after,
        identity,
    });
    let Node { e, db } = n;
    db.with_tx(|tx| e.emit_control_op(tx, &op, T0, None))
        .unwrap();
}

/// Whether C is to leave the key to others.
fn is_early(n: &mut Node, (epoch, key): &(u32, StreamKey)) -> bool {
    n.db.with_tx(|tx| Keychain::is_early_tx(tx, &PRIVATE_DOMAIN_BYTES, *epoch, stream_key_id(key)))
        .unwrap()
}

/// **A withdrawal answers a revocation of its own kind.** A revoked R by itself and as
/// the account identity, and C heard it withdraw the first only. The second stands.
#[test]
fn a_withdrawal_of_the_other_kind_is_not_taken_for_the_one_that_is_missing() {
    for by_identity in [false, true] {
        let mut n = account(5);
        let (a_id, r_id) = (n[A].id(), n[R].id());
        let key = writes_under(&mut n[FOUNDER], PRIVATE_DOMAIN_BYTES);
        let known = KnownRevocation {
            device_id: r_id,
            revoked_by: a_id,
            hlc_ms: T0 - 1,
            hlc_logical: 0,
            by_identity,
        };
        names_for(&mut n[FOUNDER], &key, vec![known], None);
        pass(&mut n, FOUNDER, C);
        assert!(is_early(&mut n[C], &key));
        n[A].revoke(r_id);
        n[A].withdraw(r_id);
        pass(&mut n, A, C);
        assert_eq!(is_early(&mut n[C], &key), by_identity);
    }
}

/// **A cut named with no revoker is answered by any later withdrawal**, and by none
/// from before it.
#[test]
fn a_cut_nobody_is_named_for_ends_with_a_later_withdrawal() {
    for (hlc_ms, answered) in [(T0 - 1, true), (T0 + 86_400_000, false)] {
        let mut n = account(5);
        let r_id = n[R].id();
        let key = writes_under(&mut n[FOUNDER], PRIVATE_DOMAIN_BYTES);
        let known = KnownRevocation {
            device_id: r_id,
            revoked_by: [0; 16],
            hlc_ms,
            hlc_logical: 0,
            by_identity: false,
        };
        names_for(&mut n[FOUNDER], &key, vec![known], None);
        pass(&mut n, FOUNDER, C);
        n[A].revoke(r_id);
        n[A].withdraw(r_id);
        pass(&mut n, A, C);
        assert_eq!(is_early(&mut n[C], &key), !answered);
    }
}

/// What the founder's next envelopes name.
fn names(n: &mut Node) -> Vec<KnownRevocation> {
    let (epoch, key) = writes_under(n, PRIVATE_DOMAIN_BYTES);
    let Node { e, db } = n;
    let (stream, id) = (PRIVATE_DOMAIN_BYTES, stream_key_id(&key));
    db.with_tx(|tx| e.keychain.known_revocations_tx(tx, &stream, epoch, id))
        .unwrap()
}

/// A revoker that is cut off itself is not named, and the time of its revocation is.
#[test]
fn a_cut_by_a_device_since_cut_off_is_named_at_its_time() {
    let mut n = account(5);
    let (a_id, r_id) = (n[A].id(), n[R].id());
    n[A].revoke(r_id);
    settle_with(&mut n, false);
    let [first] = names(&mut n[FOUNDER])[..] else {
        panic!("one revocation")
    };
    assert_eq!((first.device_id, first.revoked_by), (r_id, a_id));
    n[B].revoke(a_id);
    settle_with(&mut n, false);
    let named = names(&mut n[FOUNDER]);
    let r = named.iter().find(|k| k.device_id == r_id).unwrap();
    assert_eq!((r.revoked_by, r.hlc_ms), ([0; 16], first.hlc_ms));
}

/// **Who is named where not everybody can be.** A device with a certificate here comes
/// first however old its cut is, and then the latest cuts.
#[test]
fn an_envelope_names_the_cuts_that_matter_most() {
    let mut n = account(5);
    let r_id = n[R].id();
    n[A].revoke(r_id);
    settle_with(&mut n, false);
    for i in 0..80u8 {
        let sql = "INSERT INTO device_read_bounds (device_id, first_bound_at_ms) VALUES (?, ?)";
        let at = i64::try_from(T0).unwrap() + 1 + i64::from(i);
        let conn = n[FOUNDER].db.conn();
        conn.execute(sql, params![&[0x80 + i; 16][..], at]).unwrap();
    }
    let named = names(&mut n[FOUNDER]);
    let ids: Vec<_> = named.iter().map(|k| k.device_id).collect();
    let latest = (17..80u8).rev().map(|i| [0x80 + i; 16]);
    assert_eq!(ids, std::iter::once(r_id).chain(latest).collect::<Vec<_>>());
}

/// **A withdrawal sends no key that comes after somebody else's revocation of the same
/// device.** A and B both revoked R, and the relay kept B's from A. A takes R back. R
/// has those keys once B takes it back too.
#[test]
fn a_withdrawal_leaves_out_what_comes_after_another_revocation() {
    let mut n = account(5);
    let r_id = n[R].id();
    n[A].revoke(r_id);
    settle_with(&mut n, false);
    n[B].revoke(r_id);
    pass(&mut n, B, FOUNDER);
    for stream in DOMAINS {
        rotate(&mut n[FOUNDER], stream);
    }
    pass(&mut n, FOUNDER, A);
    let live = DOMAINS.map(|stream| (stream, writes_under(&mut n[FOUNDER], stream)));
    assert!(n[A].withdraw(r_id).keys_resent > 0, "the others");
    pass(&mut n, A, R);
    for (stream, key) in &live {
        assert!(holds(&n[A], *stream, key) && !holds(&n[R], *stream, key));
    }
    pass(&mut n, B, A);
    pass(&mut n, A, B);
    n[B].withdraw(r_id);
    pass(&mut n, B, A);
    pass(&mut n, A, R);
    for (stream, key) in &live {
        assert!(holds(&n[R], *stream, key), "nobody claims it any more");
    }
}

/// C wrote under a key B planted with it, was then told by the founder what the key goes
/// with, and removes B. Returns whether C then sealed the key to R, to A and to the
/// account identity.
fn shares_a_planted_key(told: &[(Vec<KnownRevocation>, Option<[u8; 16]>)]) -> [bool; 3] {
    let mut n = account(5);
    let (epoch, honest) = writes_under(&mut n[C], PRIVATE_DOMAIN_BYTES);
    let key = (epoch, ground_below(&honest, 9));
    let (b, c) = two(&mut n, B, C);
    plant(b, c, PRIVATE_DOMAIN_BYTES, key.0, &key.1);
    n[C].write("under B's key");
    for (after, identity) in told {
        names_for(&mut n[FOUNDER], &key, after.clone(), *identity);
    }
    pass(&mut n, FOUNDER, C);
    let b_id = n[B].id();
    n[C].revoke(b_id);
    // From the envelopes: who is sent a key that is not the account's is not recorded.
    let mut to = Vec::new();
    for op in own_meta_ops(&n[C]) {
        let inner = n[C].e.keychain.open_op(&op).unwrap();
        if let Ok(InnerOp::KeyEnvelope(p)) = crate::inner_op::decode_inner_op(&inner) {
            to.extend((p.key_id == stream_key_id(&key.1)).then_some(p.recipient));
        }
    }
    let sent = |who: usize| to.contains(&Recipient::Device(n[who].id()));
    let copied = to.iter().any(|to| matches!(to, Recipient::Identity(_)));
    [sent(R), sent(A), copied]
}

/// **Where C passes a planted key on to whoever lacks it, it leaves out the device named
/// as revoked.** One that goes with an account identity C does not know it passes on to
/// nobody: whoever that one shut out can have certified itself here since (#1640).
#[test]
fn a_shared_key_goes_to_nobody_it_is_said_to_be_kept_from() {
    let r_id = account(4)[R].id();
    let known = KnownRevocation {
        device_id: r_id,
        revoked_by: [0xaa; 16],
        hlc_ms: T0,
        hlc_logical: 0,
        by_identity: false,
    };
    assert_eq!(shares_a_planted_key(&[]), [true, true, true]);
    let revoked = (vec![known], None);
    assert_eq!(shares_a_planted_key(&[revoked]), [false, true, true]);
    let elsewhere = (Vec::new(), Some([7; 16]));
    assert_eq!(shares_a_planted_key(&[elsewhere]), [false, false, false]);
}

/// **An upgrade reads what the build before it ignored.** C took the founder's keys as
/// one that knows no such field, and is then asked by R.
#[test]
fn an_upgraded_vault_knows_what_its_keys_come_after() {
    let mut n = account(5);
    n[C].is_older_build(true);
    let live = sent_out_of_order(&mut n);
    n[C].is_older_build(false);
    for (_, (_, key)) in &live {
        assert_eq!(told_of(&n[C], key), 0);
    }
    let Node { e, db } = &mut n[C];
    assert!(e.read_key_statements(db).unwrap() > Some(0));
    assert_eq!(e.read_key_statements(db).unwrap(), None, "once");
    asks(&mut n, R, C);
    for (stream, key) in &live {
        assert!(told_of(&n[C], &key.1) > 0);
        assert!(!holds(&n[R], *stream, key));
    }
}
