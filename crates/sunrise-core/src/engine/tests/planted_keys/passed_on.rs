//! Keys that reach a device from an honest one that does not say whom it had
//! them from, and what was written under them before the revocation was heard
//! (issue #1558, ADR-0041 §Decision 4).

use super::unheard::{assert_settled, holds};
use super::*;

const DOMAINS: [[u8; 16]; 2] = [META_STREAM, PRIVATE_DOMAIN_BYTES];

/// `from` seals to `to` a key it holds, saying nothing of who else does, as
/// `core-v0.2.0` passes one on.
pub(super) fn pass_on_silently(
    from: &mut Node,
    to: &mut Node,
    stream: [u8; 16],
    epoch: u32,
    key: &StreamKey,
) {
    let op = InnerOp::KeyEnvelope(KeyEnvelopePayload {
        stream_id: stream,
        epoch,
        recipient: Recipient::Device(to.id()),
        key_id: stream_key_id(key),
        hpke_ciphertext: from
            .e
            .keychain
            .seal_key_envelope(
                &to.e.keychain.device_dh_pub(),
                &stream,
                epoch,
                key,
                from.e.rng.as_ref(),
            )
            .unwrap(),
        held_by: Vec::new(),
        after: Vec::new(),
        identity: None,
    });
    let genesis = from.e.keychain.stream_keys_at(&META_STREAM, 1)[0].clone();
    let e = &from.e;
    from.db
        .with_tx(|tx| e.emit_control_op(tx, &op, T0, Some(&(1, genesis))))
        .unwrap();
    let env = last_meta_op(from);
    to.e.apply_remote_all(&mut to.db, &env).unwrap();
}

/// **What was written under a planted key opens for everybody, though the key
/// was passed on before its writer heard** (D1). C has not heard that R is cut
/// off. R plants a key with it, and B's certificate, published again, has C seal
/// the key to B. C's word makes the key the account's. The writer is C, or B,
/// to which R sent nothing.
#[test]
fn a_planted_key_passed_on_before_its_writer_heard_still_reaches_everybody() {
    let (c, q) = (4, 5);
    for above in [0, 3] {
        for writer in [c, B] {
            let mut n = account(6);
            let (r_id, q_id) = (n[R].id(), n[q].id());
            n[A].revoke(r_id);
            for stream in DOMAINS {
                let (live, honest) = writes_under(&mut n[c], stream);
                let (r, unaware) = two(&mut n, R, c);
                plant(r, unaware, stream, live + above, &ground_below(&honest, 9));
            }
            n[B].publish_cert();
            let (b, unaware) = two(&mut n, B, c);
            deliver(&b.e, &b.db, &unaware.e, &mut unaware.db, false);
            deliver(&unaware.e, &unaware.db, &b.e, &mut b.db, false);

            let task = n[writer].write("under R's key");
            n[writer].revoke(q_id);
            settle_with(&mut n, false);
            for who in [FOUNDER, A, B, c] {
                assert!(n[who].reads(task), "device {who}, {above} above");
                let knows = n[who].e.is_read_bounded(n[who].db.conn(), &q_id);
                assert!(knows.unwrap(), "device {who}, {above} above");
            }
            assert_settled(&mut n, &[FOUNDER, A, B, c], &[R, q]);
        }
    }
}

/// **A key that arrives with nobody named is not written under while a device is
/// cut off** (D2). B is `core-v0.2.0` in what it sends: it passes R's key on as
/// its own. A knows that R is gone, and that B did not make the key, because
/// B sealed it to one device and never to the account identity.
#[test]
fn a_key_passed_on_without_its_holders_is_not_written_under() {
    for above in [0, 3] {
        for heard in [false, true] {
            let mut n = account(4);
            let r = n[R].id();
            n[A].revoke(r);
            if heard {
                settle(&mut n);
            }
            let mut planted = Vec::new();
            for stream in DOMAINS {
                let (live, honest) = writes_under(&mut n[A], stream);
                let key = ground_below(&honest, 0x5a);
                let (r, b) = two(&mut n, R, B);
                plant(r, b, stream, live + above, &key);
                let (b, a) = two(&mut n, B, A);
                pass_on_silently(b, a, stream, live + above, &key);
                planted.push((stream, live + above, key));
            }
            for (stream, epoch, key) in &planted {
                assert!(
                    holds(&n[A], *stream, &(*epoch, key.clone())),
                    "to read with"
                );
                let live = writes_under(&mut n[A], *stream);
                assert_ne!(live.1, *key);
                assert!(!holds(&n[R], *stream, &live));
            }
            let task = n[A].write("once R was gone");
            settle_with(&mut n, false);
            assert!(n[FOUNDER].reads(task) && n[B].reads(task) && !n[R].reads(task));
            assert_settled(&mut n, &[A, FOUNDER, B], &[R]);
        }
    }
}

/// **Nor does a device that had written under such a key keep it to itself.** A
/// had not heard when B passed R's key on, and wrote under it.
#[test]
fn what_was_written_under_a_key_passed_on_without_its_holders_opens() {
    let mut n = account(4);
    let r_id = n[R].id();
    n[FOUNDER].revoke(r_id);
    for stream in DOMAINS {
        let (live, honest) = writes_under(&mut n[A], stream);
        let key = ground_below(&honest, 0x5a);
        let (r, b) = two(&mut n, R, B);
        plant(r, b, stream, live + 1, &key);
        let (b, a) = two(&mut n, B, A);
        pass_on_silently(b, a, stream, live + 1, &key);
    }
    let task = n[A].write("under R's key");
    settle_with(&mut n, false);
    assert!(n[FOUNDER].reads(task) && n[B].reads(task));
    assert_settled(&mut n, &[A, FOUNDER, B], &[R]);
}

/// How many statements SQLite ran for `n` during `run`.
fn statements(n: &mut Node, run: impl FnOnce(&mut Node)) -> u64 {
    use rusqlite::trace::{TraceEvent, TraceEventCodes};
    use std::sync::atomic::{AtomicU64, Ordering};

    let ran = Arc::new(AtomicU64::new(0));
    let counter = Arc::clone(&ran);
    let count = move |_: TraceEvent<'_>| {
        counter.fetch_add(1, Ordering::Relaxed);
    };
    let mask = TraceEventCodes::SQLITE_TRACE_STMT;
    n.db.conn_mut().trace_v2(mask, Some(count)).unwrap();
    run(n);
    let stop = None::<fn(TraceEvent<'_>)>;
    n.db.conn_mut()
        .trace_v2(TraceEventCodes::empty(), stop)
        .unwrap();
    ran.load(Ordering::Relaxed)
}

/// **What a cut-off device planted costs a certificate, a withdrawal and a
/// revocation in proportion, and no more** (D4). Twice the epochs cost at most
/// twice the statements. Each is as far from the one before as may count.
#[test]
fn planted_epochs_cost_a_backfill_no_more_than_in_proportion() {
    let costs = |planted: u32| {
        let mut n = account(4);
        let (b_id, r_id) = (n[B].id(), n[R].id());
        n[A].revoke(b_id);
        settle(&mut n);
        for step in 1..=planted {
            for (i, stream) in DOMAINS.into_iter().enumerate() {
                let mut bytes = [u8::try_from(i).unwrap(); 32];
                bytes[..4].copy_from_slice(&step.to_be_bytes());
                let (r, a) = two(&mut n, R, A);
                let key = StreamKey::from_bytes(bytes);
                plant(r, a, stream, 2 + step * MAX_EPOCH_LEAP, &key);
            }
        }
        let revoked = statements(&mut n[A], |a| a.revoke(r_id));
        n[FOUNDER].publish_cert();
        let cert = last_meta_op(&n[FOUNDER]);
        let certified = statements(&mut n[A], |a| {
            a.e.apply_remote_all(&mut a.db, &cert).unwrap();
        });
        let withdrawn = statements(&mut n[A], |a| {
            a.withdraw(b_id);
        });
        [revoked, certified, withdrawn]
    };
    let (once, twice) = (costs(25), costs(50));
    for (what, (once, twice)) in ["revocation", "certificate", "withdrawal"]
        .iter()
        .zip(once.into_iter().zip(twice))
    {
        assert!(
            twice <= 2 * once,
            "a {what}: {once} statements, then {twice}"
        );
    }
}

/// **A new device writes nothing its sponsor's grant would close to the others.**
/// C has not heard that R is cut off, holds R's keys and pairs a new device. The
/// grant names no holders, so the new device writes under them. Once both hear,
/// everybody reads what it wrote, its certificate first.
#[test]
fn what_a_joiner_wrote_under_a_granted_planted_key_opens() {
    let mut n = account(5);
    let c = 4;
    let r_id = n[R].id();
    n[A].revoke(r_id);
    for stream in DOMAINS {
        let live = writes_under(&mut n[c], stream).0;
        let (r, unaware) = two(&mut n, R, c);
        plant(
            r,
            unaware,
            stream,
            live + 1,
            &StreamKey::from_bytes([9; 32]),
        );
    }
    let j = joiner(&mut n[c], 9);
    n.push(j);
    let new = n.len() - 1;
    let task = n[new].write("under R's key");
    settle_with(&mut n, false);
    for who in [FOUNDER, A, B, c] {
        assert!(n[who].reads(task), "device {who}");
    }
    assert_settled(&mut n, &[FOUNDER, A, B, c, new], &[R]);
}

/// Every vault-meta op `n` wrote, in order.
pub(super) fn own_meta_ops(n: &Node) -> Vec<Vec<u8>> {
    let sql = "SELECT envelope FROM ops WHERE device_id = ? AND stream_id = ? ORDER BY seq";
    let mut stmt = n.db.conn().prepare(sql).unwrap();
    stmt.query_map(params![&n.id()[..], &META_STREAM[..]], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// **An epoch `core-v0.2.0` minted costs nobody another.** Its copy for the
/// account identity says that it made the key, but only once the envelopes
/// before that copy are here, which say whom it sealed the key to.
#[test]
fn an_epoch_an_older_build_minted_is_written_under_once_all_of_it_arrived() {
    let mut n = account(4);
    let r_id = n[R].id();
    n[A].revoke(r_id);
    settle(&mut n);
    n[B].is_older_build(true);
    let before = own_meta_ops(&n[B]).len();
    let stream = EntityRef::new(EntityKind::Stream, PRIVATE_DOMAIN_BYTES);
    let (b, a) = two(&mut n, B, A);
    b.e.apply(&mut b.db, Command::RotateStreamKey { stream })
        .unwrap();
    let live = writes_under(b, PRIVATE_DOMAIN_BYTES);
    let envs = own_meta_ops(b).split_off(before);
    let (identity, others) = envs.split_last().unwrap();
    let may_write = |a: &mut Node| {
        let e = &a.e;
        a.db.with_tx(|tx| e.keychain.current_epoch_tx(tx, &PRIVATE_DOMAIN_BYTES))
            .unwrap()
    };
    // A's own copy, then the identity's: whom else it was sealed to is not known.
    let to_a = Recipient::Device(a.id());
    let is_mine = |env: &&Vec<u8>| {
        let inner = decode_inner_op(&b.e.keychain.open_op(env).unwrap()).unwrap();
        matches!(inner, InnerOp::KeyEnvelope(p) if p.recipient == to_a)
    };
    let mine = others.iter().find(is_mine).unwrap();
    assert!(others.len() > 1, "the founder's copy is held up");
    a.e.apply_remote_all(&mut a.db, mine).unwrap();
    assert!(holds(a, PRIVATE_DOMAIN_BYTES, &live));
    assert_eq!(may_write(a), None);
    a.e.apply_remote_all(&mut a.db, identity).unwrap();
    assert_eq!(
        a.db.conn()
            .query_row(
                "SELECT count(*) FROM stream_key_origins WHERE named_by = ?",
                [&b.id()[..]],
                |r| r.get::<_, i64>(0),
            )
            .unwrap(),
        1
    );
    assert_eq!(may_write(a), None);
    settle(&mut n);
    for who in [A, FOUNDER] {
        assert_eq!(may_write(&mut n[who]), Some(live.0), "device {who}");
        assert_eq!(writes_under(&mut n[who], PRIVATE_DOMAIN_BYTES), live);
    }
}

/// **A pairing costs no epoch** in an account that has cut a device off, though
/// the new device is told whom its keys came from only by the envelopes its
/// certificate brings, and applies the others' certificates before that.
#[test]
fn a_pairing_mints_nothing() {
    let mut n = account(4);
    let r_id = n[R].id();
    n[A].revoke(r_id);
    settle_with(&mut n, false);
    let live = DOMAINS.map(|stream| writes_under(&mut n[A], stream));
    let j = joiner(&mut n[A], 9);
    n.push(j);
    let new = n.len() - 1;
    // The rest of the account's certificates reach it first.
    for from in [FOUNDER, B, A] {
        let (to, from) = two(&mut n, new, from);
        deliver(&from.e, &from.db, &to.e, &mut to.db, false);
    }
    settle_with(&mut n, false);
    let task = n[new].write("a first task");
    settle_with(&mut n, false);
    for who in [FOUNDER, A, B, new] {
        assert!(n[who].reads(task), "device {who}");
        for (stream, live) in DOMAINS.iter().zip(&live) {
            assert_eq!(&writes_under(&mut n[who], *stream), live, "device {who}");
        }
    }
}

/// Give `to` what `minter` wrote to the vault-meta stream, but for what says
/// that a device is cut off.
pub(super) fn all_but_the_reason(n: &mut [Node], minter: usize, to: usize) {
    let says_why = |env: &Vec<u8>| {
        let inner = decode_inner_op(&n[minter].e.keychain.open_op(env).unwrap()).unwrap();
        matches!(
            inner,
            InnerOp::DeviceRevoke(_)
                | InnerOp::DeviceRevokeByIdentity(_)
                | InnerOp::DeviceReadBound(_)
        )
    };
    let (held_up, arrives): (Vec<_>, Vec<_>) =
        own_meta_ops(&n[minter]).into_iter().partition(says_why);
    assert!(!held_up.is_empty());
    let to = &mut n[to];
    for env in &arrives {
        let _ = to.e.apply_remote_all(&mut to.db, env);
    }
}

/// **An epoch is not passed on before the revocation it was minted for.** C
/// revokes Q, and what reaches the founder first is the new epoch. The hole in
/// C's log says that something C wrote is missing, so a certificate from Q does
/// not have the founder seal the epoch to it. C sends an honest device the epoch
/// itself.
#[test]
fn an_epoch_whose_minter_was_not_heard_out_is_not_passed_on() {
    let (c, q) = (4, 5);
    let mut n = account(6);
    let q_id = n[q].id();
    n[c].revoke(q_id);
    let live = writes_under(&mut n[c], META_STREAM);
    all_but_the_reason(&mut n, c, FOUNDER);
    assert!(holds(&n[FOUNDER], META_STREAM, &live));
    assert!(!n[FOUNDER]
        .e
        .is_read_bounded(n[FOUNDER].db.conn(), &q_id)
        .unwrap());

    n[q].publish_cert();
    let (from, to) = two(&mut n, q, FOUNDER);
    deliver(&from.e, &from.db, &to.e, &mut to.db, false);
    let (to, from) = two(&mut n, q, FOUNDER);
    deliver(&from.e, &from.db, &to.e, &mut to.db, false);
    assert!(!holds(&n[q], META_STREAM, &live), "the founder sent it");

    settle_with(&mut n, false);
    assert!(!holds(&n[q], META_STREAM, &live));
    assert_settled(&mut n, &[FOUNDER, A, B, c], &[q]);
}
