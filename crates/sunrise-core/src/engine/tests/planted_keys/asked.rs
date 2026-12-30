//! A device that lacks a Stream key asks for it again (#1622, ADR-0088).

use super::early::{sealed_to, sent_out_of_order};
use super::identity::{removed_unheard, with_a_restored_vault, KeptBack};
use super::passed_on::own_meta_ops;
use super::unheard::{assert_settled, rotate};
use super::*;
use crate::control_op::{DeviceKeyRequestPayload, WantedKey, MAX_WANTED_KEYS};
use crate::engine::snapshot::SnapshotApplied;

const C: usize = 4;
const DOMAINS: [[u8; 16]; 2] = [META_STREAM, PRIVATE_DOMAIN_BYTES];
pub(super) const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// `who` finds that it lacks the keys at `at`, and asks. Returns for how many it did.
pub(super) fn asks(who: &mut Node, at: &[([u8; 16], u32)]) -> usize {
    for one in at {
        who.e
            .note_lacked(*one, who.e.keychain.stream_keys_at(&one.0, one.1).len());
    }
    who.e.request_missing_keys(&mut who.db).unwrap()
}

fn takes_op(n: &mut Node, op: &[u8]) -> Result<Vec<DomainEvent>, EngineError> {
    n.e.apply_remote_all(&mut n.db, op)
}

/// `to` is sent the last vault-meta op `from` wrote.
pub(super) fn hears_the_last(n: &mut [Node], from: usize, to: usize) {
    let op = last_meta_op(&n[from]);
    takes_op(&mut n[to], &op).unwrap();
}

/// `ms` pass for what `n` counts of requests.
pub(super) fn waits(n: &Node, ms: i64) {
    let sql = "UPDATE key_requests SET last_ms = MAX(0, last_ms - ?)";
    n.db.conn().execute(sql, [ms]).unwrap();
}

/// Four devices that know each other. A rotates twice and writes, and B is away for all
/// of it. Returns how much of A's log the relay then drops.
fn b_is_away(n: &mut [Node]) -> (EntityRef, usize) {
    for _ in 0..2 {
        for stream in DOMAINS {
            rotate(&mut n[A], stream);
        }
    }
    let task = n[A].write("while B was away");
    let (a, founder) = two(n, A, FOUNDER);
    deliver(&a.e, &a.db, &founder.e, &mut founder.db, true);
    (task, own_meta_ops(&n[A]).len())
}

#[track_caller]
fn record_of(n: &mut Node, stream: [u8; 16]) -> Vec<u8> {
    let made = n.e.write_stream_snapshot(&mut n.db, &stream).unwrap();
    made.expect("a record")
}

#[track_caller]
fn takes(n: &mut Node, record: &[u8]) -> SnapshotApplied {
    n.e.apply_snapshot(&mut n.db, record).unwrap().0
}

/// **A device that was away while the vault-meta key rotated catches up**, from the
/// records and what it is answered: no rotation, and it is not paired again.
#[test]
fn a_device_back_from_an_absence_gets_the_keys_the_relay_dropped() {
    let mut n = account(4);
    let (task, dropped) = b_is_away(&mut n);
    let epochs = DOMAINS.map(|stream| n[A].e.keychain.stream_keys_at(&stream, 3).len());
    assert_eq!(epochs, [1, 1]);
    let records = DOMAINS.map(|stream| record_of(&mut n[A], stream));
    // Opening a vault puts its own certificate there.
    let Node { e, db } = &mut n[B];
    trust(e, db, e);

    assert!(matches!(
        takes(&mut n[B], &records[0]),
        SnapshotApplied::NoKey
    ));
    assert_eq!(asks(&mut n[B], &[]), 1);
    hears_the_last(&mut n, B, A);
    let answers = own_meta_ops(&n[A]).split_off(dropped);
    assert_eq!(answers.len(), 1);
    for op in &answers {
        takes_op(&mut n[B], op).unwrap();
    }
    let read = takes(&mut n[B], &records[0]);
    assert!(matches!(read, SnapshotApplied::Applied { .. }), "{read:?}");
    // The key of the other Stream is in what it can now read.
    let read = takes(&mut n[B], &records[1]);
    assert!(matches!(read, SnapshotApplied::Applied { .. }), "{read:?}");
    assert!(n[B].reads(task));
    let minted = DOMAINS.map(|stream| n[A].e.keychain.stream_keys_at(&stream, 4).len());
    assert_eq!(minted, [0, 0], "no rotation");
    let own = n[B].write("once it is back");
    settle_with(&mut n, false);
    assert!([FOUNDER, A, R].iter().all(|&i| n[i].reads(own)));
}

/// **Nor does it wait forever for the key of an op that is parked.** It asks once the
/// envelope has had time to come.
#[test]
fn a_device_asks_for_the_key_an_op_waits_for() {
    let mut n = account(4);
    let (task, _) = b_is_away(&mut n);
    let sql = "SELECT envelope FROM ops WHERE target_id = ?";
    let op: Vec<u8> = (n[A].db.conn())
        .query_row(sql, [&task.bytes()[..]], |r| r.get(0))
        .unwrap();
    let _ = takes_op(&mut n[B], &op);
    assert_eq!(asks(&mut n[B], &[]), 0);
    let later = "UPDATE deferred_ops SET received_at_ms = received_at_ms - 600000";
    assert_eq!(n[B].db.conn().execute(later, []).unwrap(), 1);
    assert_eq!(asks(&mut n[B], &[]), 1);
}

/// **A device that is cut off gets nothing by asking**, and one it is told of only by its
/// own certificate, under an identity since replaced, does not either.
#[test]
fn a_removed_device_is_answered_with_nothing() {
    let mut n = account(4);
    let r_id = n[R].id();
    n[A].revoke(r_id);
    let live = DOMAINS.map(|stream| (stream, writes_under(&mut n[A], stream)));
    let before = own_meta_ops(&n[A]).len();
    let at: Vec<_> = live.iter().map(|(s, (e, _))| (*s, *e)).collect();
    // It has not heard of its removal.
    assert_eq!(asks(&mut n[R], &at), 2);
    hears_the_last(&mut n, R, A);
    assert_eq!(own_meta_ops(&n[A]).len(), before);

    let mut n = with_a_restored_vault();
    let live = removed_unheard(&mut n, KeptBack::Transition);
    let at: Vec<_> = live.iter().map(|(s, (e, _))| (*s, *e)).collect();
    assert!(asks(&mut n[FOUNDER], &at) > 0);
    let last = last_meta_op(&n[FOUNDER]);
    let _ = takes_op(&mut n[B], &last);
    for (_, (_, key)) in &live {
        assert_eq!(sealed_to(&n[B], key, &n[FOUNDER]), 0);
    }
}

/// **A member that has not heard of a removal does not answer the removed device with a
/// key made after it** (#1600), nor does one that heard the removed device revoke whoever
/// said so (#1640). The members the key is not kept from are answered once it has heard.
#[test]
fn a_member_that_has_not_heard_answers_no_removed_device_with_a_later_key() {
    for revokes_the_maker in [false, true] {
        let mut n = account(5);
        let live = sent_out_of_order(&mut n);
        if revokes_the_maker {
            let founder = n[FOUNDER].id();
            n[R].revoke(founder);
            let (r, c) = two(&mut n, R, C);
            deliver(&r.e, &r.db, &c.e, &mut c.db, false);
        }
        let at: Vec<_> = live.iter().map(|(s, (e, _))| (*s, *e)).collect();
        assert_eq!(asks(&mut n[R], &at), 2);
        hears_the_last(&mut n, R, C);
        for (stream, (_, key)) in &live {
            assert_eq!(sealed_to(&n[C], key, &n[R]), 0, "{stream:?}");
        }
        if revokes_the_maker {
            continue;
        }
        let (a, c) = two(&mut n, A, C);
        deliver(&a.e, &a.db, &c.e, &mut c.db, false);
        assert_eq!(asks(&mut n[B], &at), 2);
        hears_the_last(&mut n, B, C);
        for (stream, (_, key)) in &live {
            assert_eq!(sealed_to(&n[C], key, &n[B]), 1, "{stream:?}");
        }
        // Sent again, a key still says what it comes after.
        let said = own_meta_ops(&n[C]).split_off(own_meta_ops(&n[C]).len() - 2);
        for op in said {
            let inner = n[C].e.keychain.open_op(&op).unwrap();
            let Ok(InnerOp::KeyEnvelope(p)) = crate::inner_op::decode_inner_op(&inner) else {
                panic!("not an answer");
            };
            assert!(p.after.iter().any(|k| k.device_id == n[R].id()));
        }
    }
}

/// **A request is sealed under the genesis, and one device asks for itself alone.** The
/// present key is what it lacks, and a lower one may be known to it only. A removed device
/// reads it, and finds only the epochs in it.
#[test]
fn a_request_is_sealed_under_the_key_every_device_has() {
    let mut n = account(4);
    b_is_away(&mut n);
    // B counts a key nobody else has.
    let planted = StreamKey::from_bytes([0x33; 32]);
    let (r, b) = two(&mut n, R, B);
    plant(r, b, META_STREAM, 2, &planted);
    assert_eq!(asks(&mut n[B], &[(META_STREAM, 3)]), 1);
    let op = last_meta_op(&n[B]);
    let env = sunrise_crypto::decode_envelope(&op).unwrap();
    assert_eq!((env.epoch, env.device_id), (1, n[B].id()));
    let genesis = [B, R].map(|i| n[i].e.keychain.stream_keys_at(&META_STREAM, 1));
    assert_eq!(genesis[0], genesis[1], "R holds it as well");
    let inner = n[B].e.keychain.open_op(&op).unwrap();
    let Ok(InnerOp::DeviceKeyRequest(asked)) = crate::inner_op::decode_inner_op(&inner) else {
        panic!("not a request");
    };
    let wanted = WantedKey {
        stream_id: META_STREAM,
        epoch: 3,
    };
    assert_eq!(asked.keys, [wanted]);
    assert!(asked.unknown.is_empty());

    // R cannot say it of B: the header is what is signed.
    let (b_id, a_id) = (n[B].id(), n[A].id());
    let at = op.windows(16).position(|bytes| bytes == b_id).unwrap();
    let mut forged = op.clone();
    forged[at..at + 16].copy_from_slice(&a_id);
    let claimed = sunrise_crypto::decode_envelope(&forged).unwrap();
    assert_eq!(claimed.device_id, a_id);
    assert!(takes_op(&mut n[FOUNDER], &forged).is_err());
}

/// **Neither side does it without end.** A key is asked for eight times, and one device is
/// answered with it eight times, each wait twice the last.
#[test]
fn a_key_is_asked_for_and_sent_only_so_often() {
    let mut n = account(4);
    b_is_away(&mut n);
    let at = [(META_STREAM, 3)];
    let key = n[A].e.keychain.stream_keys_at(&META_STREAM, 3)[0].clone();
    let sent_before = sealed_to(&n[A], &key, &n[B]);
    let mut asked = 0;
    for round in 0..12 {
        let wait = DAY_MS << (round.max(1) - 1).min(7);
        waits(&n[B], wait - 1);
        waits(&n[A], wait - 1);
        assert!(round == 0 || asks(&mut n[B], &at) == 0, "too soon");
        waits(&n[B], 1);
        waits(&n[A], 1);
        asked += asks(&mut n[B], &at);
        hears_the_last(&mut n, B, A);
    }
    assert_eq!(asked, 8);
    assert_eq!(sealed_to(&n[A], &key, &n[B]) - sent_before, 8);

    // One that does not count is still answered only so often.
    for round in 0..12 {
        waits(&n[A], DAY_MS << round.min(7));
        n[B].db
            .conn()
            .execute("DELETE FROM key_requests", [])
            .unwrap();
        for _ in 0..3 {
            n[B].db
                .conn()
                .execute("DELETE FROM key_requests", [])
                .unwrap();
            assert_eq!(asks(&mut n[B], &[(PRIVATE_DOMAIN_BYTES, 3)]), 1);
            hears_the_last(&mut n, B, A);
        }
    }
    let key = n[A].e.keychain.stream_keys_at(&PRIVATE_DOMAIN_BYTES, 3)[0].clone();
    assert_eq!(sealed_to(&n[A], &key, &n[B]), 1 + 8);
}

/// **A request that names more than it may costs no more**, and one for keys that nobody
/// has costs nothing.
#[test]
fn a_request_is_read_only_so_far() {
    let mut n = account(4);
    b_is_away(&mut n);
    let mut keys: Vec<WantedKey> = (0..u32::try_from(MAX_WANTED_KEYS).unwrap())
        .map(|i| WantedKey {
            stream_id: [0x44; 16],
            epoch: 100 + i,
        })
        .collect();
    keys.push(WantedKey {
        stream_id: META_STREAM,
        epoch: 3,
    });
    let op = InnerOp::DeviceKeyRequest(DeviceKeyRequestPayload {
        keys,
        unknown: sunrise_domain::Unknowns::new(),
    });
    let genesis = n[B].e.keychain.stream_keys_at(&META_STREAM, 1)[0].clone();
    let Node { e, db } = &mut n[B];
    db.with_tx(|tx| e.emit_control_op(tx, &op, T0, Some(&(1, genesis))))
        .unwrap();
    let before = own_meta_ops(&n[A]).len();
    hears_the_last(&mut n, B, A);
    assert_eq!(own_meta_ops(&n[A]).len(), before);
    let sql = "SELECT count(*) FROM key_requests";
    let rows: i64 = n[A].db.conn().query_row(sql, [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 0);

    // This device asks for so many in a day, however many it lacks.
    let lacks: Vec<_> = (0..400).map(|i| ([0x45; 16], 1 + i)).collect();
    assert_eq!(asks(&mut n[B], &lacks), 256);
    assert_eq!(asks(&mut n[B], &lacks), 0);
}

/// **A request that cannot be answered is stored like any other op.** No key can be sealed
/// to a device that certified itself with a zero `D_D`. If that failed the op, every member
/// would stop there and read nothing the device wrote after.
#[test]
fn a_request_of_a_device_nothing_can_be_sealed_to_stops_nobody() {
    let mut n = account(4);
    b_is_away(&mut n);
    let b_id = n[B].id();
    let sql = "UPDATE devices SET d_d_pub = zeroblob(32) WHERE device_id = ?";
    assert_eq!(n[A].db.conn().execute(sql, [&b_id[..]]).unwrap(), 1);
    let before = own_meta_ops(&n[A]).len();
    assert_eq!(asks(&mut n[B], &[(META_STREAM, 3)]), 1);
    hears_the_last(&mut n, B, A);
    assert_eq!(own_meta_ops(&n[A]).len(), before);
    let sql = "SELECT count(*) FROM ops WHERE device_id = ? AND inner_kind = 'device.key_request'";
    let kept: i64 = (n[A].db.conn())
        .query_row(sql, [&b_id[..]], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, 1);
}

/// **A device that is cut off asks for nothing** once it knows, and an account with
/// requests in it settles like any other.
#[test]
fn requests_leave_the_account_settled() {
    let mut n = account(4);
    let r_id = n[R].id();
    b_is_away(&mut n);
    assert_eq!(asks(&mut n[B], &[(META_STREAM, 3)]), 1);
    n[A].revoke(r_id);
    settle_with(&mut n, false);
    assert_eq!(asks(&mut n[R], &[(META_STREAM, 9)]), 0);
    assert_settled(&mut n, &[FOUNDER, A, B], &[R]);
}
