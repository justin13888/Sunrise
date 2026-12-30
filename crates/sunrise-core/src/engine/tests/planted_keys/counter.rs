//! A removed device that revokes the one that removed it (#1640, ADR-0041 §Decision 4).
//!
//! The relay holds the removal back from C and delivers the counter-revocation. C then
//! has whoever made its keys down as cut off, and what that device said of them has to
//! count all the same.

use super::early::{names_for, sealed_to};
use super::identity::{in_the_bundle_of, removed_unheard, with_a_restored_vault, KeptBack};
use super::passed_on::{all_but_the_reason, own_meta_ops};
use super::unheard::{holds, rotate};
use super::*;
use crate::control_op::{KnownRevocation, ResealRecipient, ShareResealRequestPayload};
use crate::engine::oplog::BackfillScope;
use crate::engine::tests::share_grant::{work_stream, Recipient as Person};

const C: usize = 4;
const D: usize = 5;
const DOMAINS: [[u8; 16]; 2] = [META_STREAM, PRIVATE_DOMAIN_BYTES];

type Live = Vec<([u8; 16], (u32, StreamKey))>;

fn pass(n: &mut [Node], from: usize, to: usize) {
    let (to, from) = two(n, to, from);
    deliver(&from.e, &from.db, &to.e, &mut to.db, false);
}

/// A removes R and rotates, and the relay keeps that from C. Where `vouched`, B passes
/// the keys on to C as well and says so. Returns the keys.
fn removed_and_unheard(n: &mut [Node], vouched: bool) -> Live {
    let r_id = n[R].id();
    n[A].revoke(r_id);
    for stream in DOMAINS {
        rotate(&mut n[A], stream);
    }
    let live = DOMAINS.map(|stream| (stream, writes_under(&mut n[A], stream)));
    if vouched {
        pass(n, A, B);
        let sql = "DELETE FROM stream_key_holders WHERE holder_device_id = ?";
        let c_id = n[C].id();
        n[B].db.conn().execute(sql, [&c_id[..]]).unwrap();
        n[C].publish_cert();
        pass(n, C, B);
        assert!(live
            .iter()
            .all(|(_, (_, k))| sealed_to(&n[B], k, &n[C]) > 0));
    }
    all_but_the_reason(n, A, C);
    if vouched {
        pass(n, B, C);
    }
    for (stream, key) in &live {
        assert!(holds(&n[C], *stream, key) && !holds(&n[R], *stream, key));
    }
    let heard = n[C].e.is_read_bounded(n[C].db.conn(), &r_id).unwrap();
    assert!(!heard);
    live.to_vec()
}

fn assert_kept_from_r(n: &[Node], live: &Live, by: &Node, why: &str) {
    for (stream, (_, key)) in live {
        assert_eq!(sealed_to(by, key, &n[R]), 0, "{why}: {stream:?}");
    }
}

/// **A removed device gets no later key by revoking whoever removed it**: not from the
/// share of what was written under the key, whoever wrote it, not for its certificate,
/// not by a second member's word it revokes as well, and not from a device paired with
/// the one it misled.
#[test]
fn a_removed_device_gains_nothing_by_revoking_its_remover() {
    for (vouched, wrote) in [(false, true), (false, false), (true, true)] {
        let mut n = account(6);
        let live = removed_and_unheard(&mut n, vouched);
        if wrote {
            n[C].write("under A's new key");
            writes_under(&mut n[C], META_STREAM);
        }
        for who in [A, B].into_iter().take(1 + usize::from(vouched)) {
            let id = n[who].id();
            n[R].revoke(id);
        }
        pass(&mut n, R, C);
        let a_id = n[A].id();
        assert!(n[C].e.is_read_bounded(n[C].db.conn(), &a_id).unwrap());
        assert_kept_from_r(&n, &live, &n[C], "the share");
        n[R].publish_cert();
        pass(&mut n, R, C);
        assert_kept_from_r(&n, &live, &n[C], "the certificate");

        let mut paired = joiner(&mut n[C], 12);
        for from in &n {
            trust(&paired.e, &mut paired.db, &from.e);
        }
        n[R].publish_cert();
        deliver(&n[R].e, &n[R].db, &paired.e, &mut paired.db, false);
        assert_kept_from_r(&n, &live, &paired, "the device paired with C");
        // Nor once R revokes C as well, whose word on them that is.
        paired.write("under A's new key");
        let c_id = n[C].id();
        n[R].revoke(c_id);
        n[R].publish_cert();
        deliver(&n[R].e, &n[R].db, &paired.e, &mut paired.db, false);
        let heard = paired.e.is_read_bounded(paired.db.conn(), &c_id);
        assert!(heard.unwrap());
        assert_kept_from_r(&n, &live, &paired, "paired with C, which is revoked");
        if vouched {
            continue;
        }

        // Everybody hears, and C reads and writes with the others again.
        settle_with(&mut n, false);
        for (stream, key) in &live {
            assert!(!holds(&n[R], *stream, key));
        }
    }
}

/// **Nor from a device C paired before that**, which writes under the keys. It has them
/// from the grant, and only C's word on what they come after. R revokes C as well.
#[test]
fn a_removed_device_gains_nothing_by_revoking_a_sponsor() {
    let mut n = account(6);
    let live = removed_and_unheard(&mut n, false);
    let mut paired = joiner(&mut n[C], 12);
    for from in &n {
        trust(&paired.e, &mut paired.db, &from.e);
    }
    paired.write("under A's new key");
    for (stream, key) in &live {
        assert_eq!(writes_under(&mut paired, *stream), *key);
    }
    for who in [A, C] {
        let id = n[who].id();
        n[R].revoke(id);
    }
    n[R].publish_cert();
    deliver(&n[R].e, &n[R].db, &paired.e, &mut paired.db, false);
    for who in [A, C] {
        let heard = paired.e.is_read_bounded(paired.db.conn(), &n[who].id());
        assert!(heard.unwrap());
    }
    assert_kept_from_r(&n, &live, &paired, "paired before R revoked");
}

/// **Nor by revoking it before its keys arrive.** A's envelope says what they come after,
/// and is heard though A is cut off here by then.
#[test]
fn a_key_that_comes_after_its_maker_was_revoked_is_kept_too() {
    let mut n = account(6);
    let (r_id, a_id) = (n[R].id(), n[A].id());
    n[A].revoke(r_id);
    rotate(&mut n[A], META_STREAM);
    let live = vec![(META_STREAM, writes_under(&mut n[A], META_STREAM))];
    pass(&mut n, A, B);
    n[R].revoke(a_id);
    pass(&mut n, R, C);
    assert!(n[C].e.is_read_bounded(n[C].db.conn(), &a_id).unwrap());
    // Only its own copy: the ones for the others say the same.
    let c_id = n[C].id();
    for op in own_meta_ops(&n[A]) {
        let inner = n[A].e.keychain.open_op(&op).unwrap();
        if let Ok(InnerOp::KeyEnvelope(p)) = crate::inner_op::decode_inner_op(&inner) {
            if p.recipient == Recipient::Device(c_id) {
                let Node { e, db } = &mut n[C];
                let _ = e.apply_remote_all(db, &op);
            }
        }
    }
    assert!(holds(&n[C], META_STREAM, &live[0].1));
    let sql = "SELECT count(*) FROM stream_key_revocations
               WHERE key_id = ?1 AND device_id = ?2 AND named_by = ?3";
    let args = rusqlite::params![&stream_key_id(&live[0].1 .1)[..], &r_id[..], &a_id[..]];
    let said: i64 = n[C].db.conn().query_row(sql, args, |r| r.get(0)).unwrap();
    assert_eq!(said, 1);
    // Something a member wrote under it, for which C passes it on.
    n[B].publish_cert();
    let op = last_meta_op(&n[B]);
    let Node { e, db } = &mut n[C];
    e.apply_remote_all(db, &op).unwrap();
    n[R].publish_cert();
    pass(&mut n, R, C);
    assert_kept_from_r(&n, &live, &n[C], "sent once A was revoked");
}

/// **Nor does an identity it shared a Stream with.** The founding laptop grants its own
/// second account a share, which a member that has not heard of the removal believes, and
/// revokes the device that removed it. Neither a member that signs for the account nor
/// one that has to ask for that has the later key sealed to the share.
#[test]
fn a_share_a_removed_device_granted_gets_no_later_key() {
    let (laptop, restored) = (FOUNDER, 4);
    for who in [restored, B] {
        let mut n = with_a_restored_vault();
        let Node { e, db } = &mut n[who];
        let stream = work_stream(e, db);
        settle_with(&mut n, false);
        let id = n[laptop].id();
        n[A].revoke(id);
        rotate(&mut n[A], *stream.bytes());
        let (epoch, key) = writes_under(&mut n[A], *stream.bytes());
        all_but_the_reason(&mut n, A, who);
        assert!(holds(&n[who], *stream.bytes(), &(epoch, key.clone())));
        let Node { e, db } = &mut n[who];
        let draft = TaskDraft {
            title: "under A's new key".into(),
            stream_id: Some(stream),
            ..Default::default()
        };
        e.apply(db, Command::CreateTask(draft)).unwrap();

        let own = Person::new(0x31);
        let Node { e, db } = &mut n[laptop];
        e.share_stream(db, stream, &own.person(), own.dh.public_bytes(), None)
            .unwrap();
        let a_id = n[A].id();
        n[laptop].revoke(a_id);
        pass(&mut n, laptop, who);
        assert!(n[who].e.is_read_bounded(n[who].db.conn(), &a_id).unwrap());
        let believed = n[who].e.stream_shares(&n[who].db, stream).unwrap();
        assert_eq!(believed.len(), 1, "it believes the grant");
        assert!(sealed_to(&n[who], &key, &n[2 + usize::from(who == B)]) > 0);
        for op in own_meta_ops(&n[who]) {
            let inner = n[who].e.keychain.open_op(&op).unwrap();
            match crate::inner_op::decode_inner_op(&inner).unwrap() {
                InnerOp::ShareGrant(p) => {
                    let grant = sunrise_crypto::decode_share_grant(&p.grant).unwrap();
                    assert_ne!(grant.terms().epoch, epoch, "sealed to the share");
                }
                InnerOp::ShareResealRequest(p) => {
                    assert_ne!(p.key_id, stream_key_id(&key), "asked for");
                }
                _ => {}
            }
        }
    }
}

/// The epochs `n` sealed a share of `stream` at, as whoever holds what the account
/// signs with.
pub(super) fn shared_at(n: &Node) -> Vec<u32> {
    own_meta_ops(n)
        .iter()
        .filter_map(|op| {
            let inner = n.e.keychain.open_op(op).unwrap();
            match crate::inner_op::decode_inner_op(&inner) {
                Ok(InnerOp::ShareGrant(p)) => {
                    let grant = sunrise_crypto::decode_share_grant(&p.grant).unwrap();
                    Some(grant.terms().epoch)
                }
                _ => None,
            }
        })
        .collect()
}

/// `n` asks whoever signs for the account to seal `key` to the share of `to`.
pub(super) fn asks_for_a_share(
    n: &mut Node,
    stream: EntityRef,
    (epoch, key): (u32, &StreamKey),
    to: &Person,
) {
    let request = InnerOp::ShareResealRequest(ShareResealRequestPayload {
        stream_id: *stream.bytes(),
        epoch,
        key_id: stream_key_id(key),
        recipients: vec![ResealRecipient {
            identity_id: to.identity_id(),
        }],
        unknown: sunrise_domain::Unknowns::new(),
    });
    let Node { e, db } = n;
    db.with_tx(|tx| e.emit_control_op(tx, &request, T0, None))
        .unwrap();
}

/// `to` is sent what `from` wrote to the vault-meta stream but any revocation, and any key
/// envelope for somebody else: nothing says anything of a key before its own copy does.
fn only_its_own_keys(n: &mut [Node], from: usize, to: usize) {
    let me = Recipient::Device(n[to].id());
    for op in own_meta_ops(&n[from]) {
        let inner = n[from].e.keychain.open_op(&op).unwrap();
        let skip = match crate::inner_op::decode_inner_op(&inner) {
            Ok(InnerOp::KeyEnvelope(p)) => p.recipient != me,
            Ok(InnerOp::DeviceRevoke(_) | InnerOp::DeviceRevokeByIdentity(_)) => true,
            _ => false,
        };
        if !skip {
            let Node { e, db } = &mut n[to];
            let _ = e.apply_remote_all(db, &op);
        }
    }
}

/// **Nor where the removed device asks for it.** It has the id of the key from a member that
/// had not heard either, whose own ops it still reads. The request can come before the
/// key does.
#[test]
fn a_removed_device_has_no_later_key_sealed_to_its_share_by_asking() {
    let (laptop, restored) = (FOUNDER, 4);
    for asks_first in [false, true] {
        let mut n = with_a_restored_vault();
        let Node { e, db } = &mut n[restored];
        let stream = work_stream(e, db);
        settle_with(&mut n, false);
        let own = Person::new(0x31);
        let Node { e, db } = &mut n[laptop];
        e.share_stream(db, stream, &own.person(), own.dh.public_bytes(), None)
            .unwrap();
        let id = n[laptop].id();
        n[A].revoke(id);
        rotate(&mut n[A], *stream.bytes());
        let (epoch, key) = writes_under(&mut n[A], *stream.bytes());
        asks_for_a_share(&mut n[laptop], stream, (epoch, &key), &own);
        if asks_first {
            pass(&mut n, laptop, restored);
            only_its_own_keys(&mut n, A, restored);
        } else {
            all_but_the_reason(&mut n, A, restored);
            pass(&mut n, laptop, restored);
        }
        let sent = &n[restored];
        assert!(holds(sent, *stream.bytes(), &(epoch, key)));
        assert_eq!(sent.e.stream_shares(&sent.db, stream).unwrap().len(), 1);
        assert!(!shared_at(sent).contains(&epoch), "first: {asks_first}");
    }
}

/// **An honest request waits for the revocation and is then answered.** A signs for nobody
/// and asks for the share it knows of to be sealed the key it made.
#[test]
fn a_share_gets_the_later_key_once_the_sender_has_heard() {
    let (laptop, restored) = (FOUNDER, 4);
    let mut n = with_a_restored_vault();
    let Node { e, db } = &mut n[restored];
    let stream = work_stream(e, db);
    let ada = Person::new(0x31);
    e.share_stream(db, stream, &ada.person(), ada.dh.public_bytes(), None)
        .unwrap();
    settle_with(&mut n, false);
    let id = n[laptop].id();
    n[A].revoke(id);
    let (epoch, key) = writes_under(&mut n[A], *stream.bytes());
    all_but_the_reason(&mut n, A, restored);
    assert!(holds(&n[restored], *stream.bytes(), &(epoch, key)));
    assert!(
        !shared_at(&n[restored]).contains(&epoch),
        "it has not heard"
    );
    pass(&mut n, A, restored);
    assert!(n[restored]
        .e
        .is_read_bounded(n[restored].db.conn(), &id)
        .unwrap());
    assert!(shared_at(&n[restored]).contains(&epoch), "it has");
}

/// **Nor does the account identity it holds get one**: no copy in the share, and none in
/// the key bundle. The founding device is the one removed here.
#[test]
fn an_old_identity_is_sealed_no_key_once_its_replacer_is_revoked() {
    let (laptop, c, replacer) = (FOUNDER, B, 4);
    for kept in [KeptBack::RevocationAndTransition, KeptBack::Transition] {
        let mut n = with_a_restored_vault();
        let live = removed_unheard(&mut n, kept);
        n[c].write("under the new key");
        let first = super::identity::holds_the_laptops_identity(&mut n, 77);
        let id = n[replacer].id();
        n[laptop].revoke(id);
        pass(&mut n, laptop, c);
        if kept == KeptBack::RevocationAndTransition {
            assert!(n[c].e.is_read_bounded(n[c].db.conn(), &id).unwrap());
        }
        let ids: Vec<[u8; 8]> = live.iter().map(|(_, (_, k))| stream_key_id(k)).collect();
        for op in own_meta_ops(&n[c]) {
            let inner = n[c].e.keychain.open_op(&op).unwrap();
            if let Ok(InnerOp::KeyEnvelope(p)) = crate::inner_op::decode_inner_op(&inner) {
                let to_identity = matches!(p.recipient, Recipient::Identity(_));
                assert!(!(to_identity && ids.contains(&p.key_id)), "{kept:?}");
            }
        }
        // C heard that the laptop was removed, or takes the identity the laptop made.
        let heard = kept == KeptBack::Transition;
        n.push(first);
        let holder = if heard { n.len() - 1 } else { laptop };
        let got = in_the_bundle_of(&mut n, c, holder);
        for (stream, (_, key)) in &live {
            assert!(!got.contains(&(*stream, stream_key_id(key))), "{kept:?}");
        }
    }
}

/// **Nor does a vault restored from the code hand it one of its bundle**: the publisher
/// was told more of the key than a bundle can say, and R revokes the publisher.
#[test]
fn a_restored_vault_shares_no_key_of_its_bundle_once_the_publisher_is_revoked() {
    let mut n = account(5);
    let live = super::early::sent_out_of_order(&mut n);
    let bundle = super::identity::pins(&mut n, C);
    let mut restored = super::pinned::restored_from(&bundle);
    for from in &n {
        trust(&restored.e, &mut restored.db, &from.e);
    }
    restored.write("under a key of the bundle");
    restored.publish_cert();
    let c_id = n[C].id();
    n[R].revoke(c_id);
    n[R].publish_cert();
    deliver(&n[R].e, &n[R].db, &restored.e, &mut restored.db, false);
    let heard = restored.e.is_read_bounded(restored.db.conn(), &c_id);
    assert!(heard.unwrap());
    for (stream, key) in &live {
        assert!(holds(&restored, *stream, key));
    }
    assert_kept_from_r(&n, &live, &restored, "a vault restored from C's bundle");
}

/// `r` plants a key with `to` that it says comes after a revocation of `named`.
fn plants_a_lie(r: &mut Node, to: &mut Node, named: [u8; 16], at: &(u32, StreamKey)) {
    let sealed = r.e.keychain.seal_key_envelope(
        &to.e.keychain.device_dh_pub(),
        &PRIVATE_DOMAIN_BYTES,
        at.0,
        &at.1,
        r.e.rng.as_ref(),
    );
    let op = InnerOp::KeyEnvelope(KeyEnvelopePayload {
        stream_id: PRIVATE_DOMAIN_BYTES,
        epoch: at.0,
        recipient: Recipient::Device(to.id()),
        key_id: stream_key_id(&at.1),
        hpke_ciphertext: sealed.unwrap(),
        held_by: Vec::new(),
        after: vec![KnownRevocation {
            device_id: named,
            revoked_by: [0; 16],
            hlc_ms: T0,
            hlc_logical: 0,
            by_identity: false,
        }],
        identity: None,
    });
    let genesis = r.e.keychain.stream_keys_at(&META_STREAM, 1)[0].clone();
    let e = &r.e;
    r.db.with_tx(|tx| e.emit_control_op(tx, &op, T0, Some(&(1, genesis))))
        .unwrap();
    let env = last_meta_op(r);
    to.e.apply_remote_all(&mut to.db, &env).unwrap();
}

/// **What it costs: a device that was rightly removed can keep a key it planted from a
/// member**, by naming that one. The others get it. What was written under it reaches the
/// member with the Stream's next snapshot, which goes under a later key.
#[test]
fn a_removed_device_keeps_a_member_from_a_planted_key_until_the_next_snapshot() {
    let mut n = account(6);
    let (r_id, b_id) = (n[R].id(), n[B].id());
    let live = writes_under(&mut n[C], PRIVATE_DOMAIN_BYTES).0;
    let planted = (live + 1, StreamKey::from_bytes([0x5a; 32]));
    let (r, c) = two(&mut n, R, C);
    plants_a_lie(r, c, b_id, &planted);
    let task = n[C].write("before C heard");
    assert_eq!(writes_under(&mut n[C], PRIVATE_DOMAIN_BYTES), planted);
    n[A].revoke(r_id);
    settle_with(&mut n, false);
    for who in [FOUNDER, A, D] {
        assert!(n[who].reads(task), "device {who}");
    }
    assert!(!n[B].reads(task), "named by R");
    let Node { e, db } = &mut n[C];
    let record = e.write_stream_snapshot(db, &PRIVATE_DOMAIN_BYTES);
    let record = record.unwrap().expect("C writes above the planted key");
    let Node { e, db } = &mut n[B];
    e.apply_snapshot(db, &record).unwrap();
    assert!(n[B].reads(task), "with the snapshot");
}

/// **It cannot do that to a key it did not give, nor begin to once it is removed.** R says
/// that keys which A made come after a revocation of B: of one while R was still a
/// member, and of the others once it was not.
#[test]
fn a_removed_device_says_nothing_new_of_a_key() {
    let mut n = account(6);
    let (r_id, b_id) = (n[R].id(), n[B].id());
    let private = PRIVATE_DOMAIN_BYTES;
    let mut keys = Vec::new();
    for _ in 0..2 {
        rotate(&mut n[A], private);
        keys.push(writes_under(&mut n[A], private));
        settle(&mut n);
    }
    let lie = KnownRevocation {
        device_id: b_id,
        revoked_by: [0; 16],
        hlc_ms: T0,
        hlc_logical: 0,
        by_identity: false,
    };
    names_for(&mut n[R], &keys[0], vec![lie], None);
    pass(&mut n, R, C);
    n[A].revoke(r_id);
    settle_with(&mut n, false);
    keys.push(writes_under(&mut n[A], private));
    settle_with(&mut n, false);
    assert!(!holds(&n[R], private, &keys[2]));
    for key in &keys[1..] {
        let (r, c) = two(&mut n, R, C);
        plants_a_lie(r, c, b_id, key);
    }
    let sql = "DELETE FROM stream_key_holders WHERE holder_device_id = ?";
    n[C].db.conn().execute(sql, [&b_id[..]]).unwrap();
    let public = n[B].e.keychain.device_dh_pub();
    let Node { e, db } = &mut n[C];
    db.with_tx(|tx| e.backfill_key_envelopes(tx, &b_id, &public, T0, BackfillScope::Missing))
        .unwrap();
    for (i, (_, key)) in keys.iter().enumerate() {
        assert!(sealed_to(&n[C], key, &n[B]) > 0, "key {i}");
    }
}

/// **Its word ends where the user removed it.** C removes A itself, for its own reasons,
/// and answers R for the keys A made.
#[test]
fn a_device_removed_here_keeps_no_key_from_anybody() {
    let mut n = account(6);
    let live = removed_and_unheard(&mut n, false);
    let a_id = n[A].id();
    n[C].revoke(a_id);
    let sql = "DELETE FROM stream_key_holders WHERE holder_device_id = ?";
    let r_id = n[R].id();
    n[C].db.conn().execute(sql, [&r_id[..]]).unwrap();
    n[R].publish_cert();
    pass(&mut n, R, C);
    // Not the vault-meta key: that is only sent where something was written under it.
    let (_, (_, key)) = &live[1];
    assert!(sealed_to(&n[C], key, &n[R]) > 0);
}
