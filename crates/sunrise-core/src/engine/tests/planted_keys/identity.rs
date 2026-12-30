//! Keys that belong to an account identity a device has not heard of (#1600,
//! ADR-0041 §Decision 4). The identity it knows is one a removed device can hold,
//! so nothing it seals to that identity carries such a key.
//!
//! The founding device is lost. A vault restored from the recovery code, N,
//! revokes it and replaces the identity, which mints every Stream again. The relay
//! gives C the new keys and keeps the reason from it.

use super::super::super::oplog::EnvelopeRecipients;
use super::passed_on::own_meta_ops;
use super::unheard::holds;
use super::*;
use crate::engine::key_bundle::KeyBundlePlan;
use crate::key_bundle_sync::{settle as settle_pin, Decision};

/// The founding device, which holds `ID_D_priv`.
const LAPTOP: usize = FOUNDER;
const C: usize = B;
pub(super) const N: usize = 4;
const STREAMS: [[u8; 16]; 2] = [META_STREAM, PRIVATE_DOMAIN_BYTES];

/// What the relay keeps from C of what N wrote.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum KeptBack {
    RevocationAndTransition,
    Transition,
}

/// `account(4)` and a vault that holds the identity too, as a recovery leaves one.
pub(super) fn with_a_restored_vault() -> Vec<Node> {
    restored_beside(4)
}

/// `account(count)` and, last, a vault that holds the identity too.
pub(super) fn restored_beside(count: u8) -> Vec<Node> {
    let mut n = account(count);
    let mut restored = holds_the_laptops_identity(&mut n, 9);
    restored.e.publish_device_cert(&mut restored.db).unwrap();
    restored.e.advertise_features(&mut restored.db).unwrap();
    n.push(restored);
    settle_with(&mut n, false);
    n
}

/// A vault with the identity the laptop holds now, that nobody knows of.
pub(super) fn holds_the_laptops_identity(n: &mut [Node], seed: u8) -> Node {
    let clock = Arc::new(FakeClock(PLMutex::new(T0)));
    let mut vault = Node::new(engine_random_keys(ROOT, [seed; 32], clock));
    let plan = plan_of(&mut n[LAPTOP]);
    let bundle = n[LAPTOP].e.seal_key_bundle(&plan).unwrap();
    vault.e.apply_key_bundle(&mut vault.db, &bundle).unwrap();
    vault
}

/// Everything N wrote but the ops of `kinds`, in its order.
pub(super) fn pass_but(n: &mut [Node], to: usize, kinds: &[&str]) {
    let ops: Vec<(String, Vec<u8>)> = {
        let conn = n[N].db.conn();
        let mut stmt = conn
            .prepare("SELECT inner_kind, envelope FROM ops WHERE device_id = ? ORDER BY rowid")
            .unwrap();
        let rows = stmt
            .query_map(params![&n[N].id()[..]], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        rows.map(Result::unwrap).collect()
    };
    let mut kept = 0;
    for (kind, op) in ops {
        if kinds.iter().any(|k| kind.starts_with(k)) {
            kept += 1;
            continue;
        }
        let Node { e, db } = &mut n[to];
        let _ = e.apply_remote_all(db, &op);
    }
    assert!(kept >= kinds.len(), "{kinds:?} were to be kept back");
}

/// The vault-meta key N sealed its last replacement of the identity under.
pub(super) fn of_the_replacement(n: &[Node]) -> (u32, [u8; 8]) {
    let sql = "SELECT t.meta_epoch FROM ops o JOIN identity_transitions t
                 ON o.device_id = t.emitter_device_id AND o.target_id = t.to_identity_id
               WHERE o.device_id = ? ORDER BY o.seq DESC LIMIT 1";
    let id = n[N].id();
    let row = n[N].db.conn().query_row(sql, [&id[..]], |r| r.get(0));
    let epoch: u32 = row.unwrap();
    let keys = n[N].e.keychain.stream_keys_at(&META_STREAM, epoch);
    (epoch, stream_key_id(&keys[0]))
}

/// `to` is sent what N wrote to the vault-meta stream before its last replacement of the
/// identity, without any replacement, and without the revocation unless `revoked`.
pub(super) fn hears_up_to_the_replacement(n: &mut [Node], to: usize, revoked: bool) {
    let ops: Vec<Vec<u8>> = {
        let sql = "SELECT envelope FROM ops
                   WHERE device_id = ?1 AND stream_id = ?2 AND inner_kind != 'identity.transition'
                     AND (?3 OR inner_kind NOT LIKE 'device.revoke%')
                     AND seq < (SELECT MAX(seq) FROM ops
                                WHERE device_id = ?1 AND inner_kind = 'identity.transition')
                   ORDER BY seq";
        let mut stmt = n[N].db.conn().prepare(sql).unwrap();
        let args = params![&n[N].id()[..], &META_STREAM[..], revoked];
        let rows = stmt.query_map(args, |r| r.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    let Node { e, db } = &mut n[to];
    for op in ops {
        let _ = e.apply_remote_all(db, &op);
    }
}

/// N removes the laptop and replaces the identity, and C is sent the keys N made
/// then and not what `kept` says. Returns those keys.
pub(super) fn removed_unheard(n: &mut [Node], kept: KeptBack) -> Vec<([u8; 16], (u32, StreamKey))> {
    let laptop = n[LAPTOP].id();
    n[N].revoke(laptop);
    let Node { e, db } = &mut n[N];
    let keep_recovery_code = false;
    e.apply(db, Command::RotateIdentity { keep_recovery_code })
        .unwrap();
    let live = STREAMS.map(|stream| (stream, writes_under(&mut n[N], stream)));
    let kinds: &[&str] = match kept {
        KeptBack::RevocationAndTransition => &["device.revoke", "identity.transition"],
        KeptBack::Transition => &["identity.transition"],
    };
    pass_but(n, C, kinds);
    for (stream, key) in &live {
        assert!(holds(&n[C], *stream, key) && !holds(&n[LAPTOP], *stream, key));
    }
    let heard = n[C].e.is_read_bounded(n[C].db.conn(), &laptop).unwrap();
    assert_eq!(heard, kept == KeptBack::Transition);
    live.to_vec()
}

/// The keys in the bundle C would pin, as whoever holds the identity C knows
/// opens it.
pub(super) fn in_the_bundle_of(
    n: &mut [Node],
    who: usize,
    opens: usize,
) -> Vec<([u8; 16], [u8; 8])> {
    let plan = plan_of(&mut n[who]);
    let bytes = n[who].e.seal_key_bundle(&plan).unwrap();
    let bundle = sunrise_crypto::decode_key_bundle(&bytes).unwrap();
    let keychain = &n[opens].e.keychain;
    let verified = keychain.verify_key_bundle(&bundle).unwrap();
    let keys = keychain.open_key_bundle(&verified).unwrap();
    keys.iter()
        .map(|k| (k.stream_id, stream_key_id(&k.key)))
        .collect()
}

/// **A removed device that holds the old identity reads no later key in a bundle
/// of a device that has not heard of the new one.**
#[test]
fn a_bundle_for_the_old_identity_has_no_key_of_the_new_one() {
    for kept in [KeptBack::RevocationAndTransition, KeptBack::Transition] {
        let mut n = with_a_restored_vault();
        let live = removed_unheard(&mut n, kept);
        let got = in_the_bundle_of(&mut n, C, LAPTOP);
        assert!(!got.is_empty(), "it bundles what it had before");
        for (stream, (_, key)) in &live {
            let leaked = got.contains(&(*stream, stream_key_id(key)));
            assert!(!leaked, "{kept:?}: the laptop reads {stream:?}");
        }
    }
}

/// **Nor in the bundle of a device it is paired with** (#1614): the joiner has the keys
/// from a grant, and is sent none of what names the new identity.
#[test]
fn a_joiner_bundles_no_key_its_sponsor_was_told_goes_with_another_identity() {
    for kept in [KeptBack::RevocationAndTransition, KeptBack::Transition] {
        let mut n = with_a_restored_vault();
        let live = removed_unheard(&mut n, kept);
        let j = joiner(&mut n[C], 12);
        n.push(j);
        let new = n.len() - 1;
        let got = in_the_bundle_of(&mut n, new, LAPTOP);
        assert!(!got.is_empty(), "it bundles what the account had before");
        for (stream, key) in &live {
            assert!(holds(&n[new], *stream, key), "the grant has it");
            let leaked = got.contains(&(*stream, stream_key_id(&key.1)));
            assert!(!leaked, "{kept:?}: the laptop reads {stream:?}");
        }
    }
}

/// **The same for the key the replacement is sealed under**, which names no identity.
/// The grant says who made it, so the joiner knows what it goes with once it has the
/// replacement and nothing else.
#[test]
fn a_joiner_knows_whose_next_identity_a_key_goes_with() {
    let mut n = with_a_restored_vault();
    let laptop = n[LAPTOP].id();
    n[N].revoke(laptop);
    replaces_the_identity(&mut n);
    let (epoch, key_id) = of_the_replacement(&n);
    hears_up_to_the_replacement(&mut n, C, true);
    let j = joiner(&mut n[C], 12);
    n.push(j);
    let new = n.len() - 1;
    let named = (META_STREAM, key_id);
    assert_eq!(
        n[new].e.keychain.stream_keys_at(&META_STREAM, epoch).len(),
        1
    );
    assert!(!in_the_bundle_of(&mut n, new, LAPTOP).contains(&named));

    // The zero bytes stand for N's identity and not for the sponsor's, which is what
    // they would be taken for if the grant did not say who made the key.
    let sql = "SELECT made_by FROM stream_key_origins WHERE key_id = ?1 AND named_by = ?2";
    let by = n[C].id();
    let args = params![&key_id[..], &by[..]];
    let maker: Vec<u8> = n[new].db.conn().query_row(sql, args, |r| r.get(0)).unwrap();
    assert_eq!(maker, n[N].id());
}

/// **A key a sponsor holds is one it seals to the identity it is under.** Where that was
/// replaced to shut a device out, a joiner that learns so writes under none of them, though
/// it was sent nothing its sponsor wrote.
#[test]
fn a_joiner_does_not_write_under_a_key_of_an_identity_since_replaced() {
    let mut n = with_a_restored_vault();
    let stream = [0x5a; 16];
    let old = writes_under(&mut n[C], stream);
    let j = joiner(&mut n[C], 12);
    n.push(j);
    let new = n.len() - 1;
    assert_eq!(writes_under(&mut n[new], stream), old);
    // N knows it, and so gives it the key the replacement is sealed under.
    let (from, to) = two(&mut n, new, N);
    deliver(&from.e, &from.db, &to.e, &mut to.db, false);
    let laptop = n[LAPTOP].id();
    n[N].revoke(laptop);
    replaces_the_identity(&mut n);
    // The revocation alone would have it mint.
    pass_but(&mut n, new, &["device.revoke"]);
    assert_eq!(
        n[new].e.keychain.identity_id(),
        n[N].e.keychain.identity_id()
    );
    let (epoch, _) = writes_under(&mut n[new], stream);
    assert!(epoch > old.0, "it mints above");
}

/// **It is left out until this device learns of the identity, and no longer.** The
/// revocation is still missing then.
#[test]
fn the_new_identity_brings_its_keys_back_into_the_bundle() {
    let mut n = with_a_restored_vault();
    let live = removed_unheard(&mut n, KeptBack::RevocationAndTransition);
    pass_but(&mut n, C, &["device.revoke"]);
    assert_eq!(n[C].e.keychain.identity_id(), n[N].e.keychain.identity_id());
    let got = in_the_bundle_of(&mut n, C, N);
    for (stream, (_, key)) in &live {
        assert!(got.contains(&(*stream, stream_key_id(key))), "{stream:?}");
    }
}

/// **The key the replacement is sealed under names no identity**, since its maker had
/// not moved. Whoever has it and not the replacement seals it to nobody's.
#[test]
fn a_key_made_for_the_next_identity_is_kept_from_this_one() {
    let mut n = with_a_restored_vault();
    let laptop = n[LAPTOP].id();
    n[N].revoke(laptop);
    let Node { e, db } = &mut n[N];
    let keep_recovery_code = false;
    e.apply(db, Command::RotateIdentity { keep_recovery_code })
        .unwrap();
    let (epoch, _) = of_the_replacement(&n);
    hears_up_to_the_replacement(&mut n, C, true);
    let keys = n[C].e.keychain.stream_keys_at(&META_STREAM, epoch);
    assert_eq!(keys.len(), 1, "C was sent the key");
    let got = in_the_bundle_of(&mut n, C, LAPTOP);
    assert!(!got.contains(&(META_STREAM, stream_key_id(&keys[0]))));

    settle_with(&mut n, false);
    let got = in_the_bundle_of(&mut n, C, N);
    assert!(got.contains(&(META_STREAM, stream_key_id(&keys[0]))));
}

/// **A bundle of the identity C was told of is not replaced**, since it has what C
/// leaves out. One of an identity nobody named is.
#[test]
fn a_pinned_bundle_of_the_new_identity_is_left_in_place() {
    use super::super::super::key_bundle::PinnedKeyBundle;
    let mut n = with_a_restored_vault();
    let judge = |n: &[Node], who: usize, bytes: &[u8]| {
        n[who].e.judge_pinned_key_bundle(&n[who].db, bytes).unwrap()
    };
    removed_unheard(&mut n, KeptBack::RevocationAndTransition);
    let plan = plan_of(&mut n[N]);
    let new = n[N].e.seal_key_bundle(&plan).unwrap();
    assert_eq!(judge(&n, C, &new), PinnedKeyBundle::OfANextIdentity);
    // A has heard nothing at all, so it takes the bundle for a stranger's.
    let refused = PinnedKeyBundle::Refused("other_identity");
    assert_eq!(judge(&n, A, &new), refused);
    // And one of the old identity is replaced by whoever moved on.
    let plan = plan_of(&mut n[A]);
    let old = n[A].e.seal_key_bundle(&plan).unwrap();
    assert_eq!(judge(&n, N, &old), refused);
    pass_but(&mut n, C, &["device.revoke"]);
    assert!(matches!(judge(&n, C, &new), PinnedKeyBundle::Valid(_)));
}

/// Where the account identity stayed, a key goes into the bundle whatever this
/// device has not heard: who it is sealed to there had it from the key's maker.
#[test]
fn a_missing_revocation_alone_leaves_no_key_out_of_the_bundle() {
    let mut n = account(5);
    let live = super::early::sent_out_of_order(&mut n);
    let got = in_the_bundle_of(&mut n, 4, LAPTOP);
    for (stream, (_, key)) in &live {
        assert!(got.contains(&(*stream, stream_key_id(key))), "{stream:?}");
    }
}

/// N replaces the identity and hands the next one to no holder of the old.
pub(super) fn replaces_the_identity(n: &mut [Node]) {
    let Node { e, db } = &mut n[N];
    let keep_recovery_code = false;
    e.apply(db, Command::RotateIdentity { keep_recovery_code })
        .unwrap();
}

/// Whether the laptop opens a copy of `key` that `from` sealed to the identity.
fn laptop_opens(n: &[Node], from: usize, key: &StreamKey) -> bool {
    own_meta_ops(&n[from]).iter().any(|op| {
        let inner = n[from].e.keychain.open_op(op).unwrap();
        let Ok(InnerOp::KeyEnvelope(p)) = crate::inner_op::decode_inner_op(&inner) else {
            return false;
        };
        let to = crate::keychain::EnvelopeRecipient::Identity;
        matches!(p.recipient, Recipient::Identity(_))
            && p.key_id == stream_key_id(key)
            && n[LAPTOP]
                .e
                .keychain
                .open_key_envelope(to, &p.stream_id, p.epoch, &p.hpke_ciphertext)
                .is_ok()
    })
}

/// Every member writes to every Stream, and is told what the others wrote.
fn all_write(n: &mut [Node], deaf: bool) -> Vec<(u32, [u8; 8])> {
    let mut keys = Vec::new();
    for who in [A, C, N] {
        for stream in STREAMS {
            let (epoch, key) = writes_under(&mut n[who], stream);
            keys.push((epoch, stream_key_id(&key)));
        }
        for to in [A, C, N].into_iter().filter(|to| *to != who) {
            if deaf && who == N && to == C {
                pass_but(n, C, &["identity.transition"]);
            } else {
                let (from, to) = two(n, who, to);
                deliver(&from.e, &from.db, &to.e, &mut to.db, false);
            }
        }
    }
    keys
}

/// **What a device that has not heard of the new identity mints, nobody who has writes
/// under** (D9): it is sealed to the old one, which the laptop holds. They mint above it
/// once, and no two of them go on doing so, whether that device hears or not.
#[test]
fn nobody_who_knows_better_writes_under_a_key_for_the_old_identity() {
    for hears in [true, false] {
        let mut n = with_a_restored_vault();
        removed_unheard(&mut n, KeptBack::Transition);
        let Node { e, db } = &mut n[C];
        for stream in STREAMS {
            let stream = EntityRef::new(EntityKind::Stream, stream);
            e.apply(db, Command::RotateStreamKey { stream }).unwrap();
        }
        let made = STREAMS.map(|stream| writes_under(&mut n[C], stream));
        for (_, key) in &made {
            assert!(laptop_opens(&n, C, key), "C knows no other identity");
        }
        let (c, a) = two(&mut n, C, A);
        deliver(&c.e, &c.db, &a.e, &mut a.db, false);
        let (c, restored) = two(&mut n, C, N);
        deliver(&c.e, &c.db, &restored.e, &mut restored.db, false);
        let (restored, a) = two(&mut n, N, A);
        deliver(&restored.e, &restored.db, &a.e, &mut a.db, false);
        if hears {
            settle_with(&mut n, false);
        }
        for who in [A, N].into_iter().chain(hears.then_some(C)) {
            for (stream, key) in STREAMS.into_iter().zip(&made) {
                assert!(holds(&n[who], stream, key), "{who} reads with it");
                let (_, writes) = writes_under(&mut n[who], stream);
                assert_ne!(
                    stream_key_id(&writes),
                    stream_key_id(&key.1),
                    "{who} {stream:?}"
                );
            }
        }
        all_write(&mut n, !hears);
        let settled = all_write(&mut n, !hears);
        assert_eq!(all_write(&mut n, !hears), settled, "nobody mints again");
        assert_eq!(settled[..2], settled[2..4]);
        assert_eq!(settled[..2], settled[4..]);
        for (stream, key) in STREAMS.into_iter().zip(&made) {
            assert_ne!(
                writes_under(&mut n[C], stream).1.as_bytes(),
                key.1.as_bytes()
            );
        }
    }
}

/// `n` forgets who was sent what `holder` was, so that it sends it that again.
fn forget_sent_to(n: &Node, holder: [u8; 16]) {
    let sql = "DELETE FROM stream_key_holders WHERE holder_device_id = ?";
    n.db.conn().execute(sql, [&holder[..]]).unwrap();
}

/// **A device that joins is told of it with the key**, by one that knows better and has
/// not written since.
#[test]
fn a_key_for_the_old_identity_is_passed_on_as_one() {
    let mut n = with_a_restored_vault();
    removed_unheard(&mut n, KeptBack::Transition);
    let stream = EntityRef::new(EntityKind::Stream, PRIVATE_DOMAIN_BYTES);
    let Node { e, db } = &mut n[C];
    e.apply(db, Command::RotateStreamKey { stream }).unwrap();
    let (_, made) = writes_under(&mut n[C], PRIVATE_DOMAIN_BYTES);
    let old = n[LAPTOP].e.keychain.identity_id();
    settle_with(&mut n, false);
    let head = n[A].e.keychain.identity_id();
    assert_ne!(old, head);
    let r = n[R].id();
    forget_sent_to(&n[A], r);
    let before = own_meta_ops(&n[A]).len();
    n[R].publish_cert();
    let (r, a) = two(&mut n, R, A);
    deliver(&r.e, &r.db, &a.e, &mut a.db, false);
    let mut said = Vec::new();
    for op in &own_meta_ops(&n[A])[before..] {
        let inner = n[A].e.keychain.open_op(op).unwrap();
        if let Ok(InnerOp::KeyEnvelope(p)) = crate::inner_op::decode_inner_op(&inner) {
            said.extend((p.key_id == stream_key_id(&made)).then_some(p.identity));
        }
    }
    assert_eq!(said, [Some(old)]);
}

/// An ordinary removal by the founding device carries the next identity to whoever
/// holds the one before, so no key for that one has to be replaced.
#[test]
fn a_replacement_that_carries_costs_no_stream_an_epoch() {
    let mut n = account(4);
    let r = n[R].id();
    n[FOUNDER].revoke(r);
    settle(&mut n);
    let genesis = n[R].e.keychain.identity_id();
    assert_ne!(n[A].e.keychain.identity_id(), genesis);
    for stream in STREAMS {
        let (_, made) = writes_under(&mut n[FOUNDER], stream);
        for who in [A, B] {
            let (_, writes) = writes_under(&mut n[who], stream);
            assert_eq!(writes.as_bytes(), made.as_bytes());
        }
    }
}

/// N mints the vault-meta epoch a replacement of the identity starts with, and stops
/// there. Returns the key.
pub(super) fn is_interrupted(n: &mut [Node]) -> (u32, StreamKey) {
    let Node { e, db } = &mut n[N];
    db.with_tx(|tx| {
        let under = e.control_key(tx, T0)?;
        let rng = e.rng.as_ref();
        let (epoch, key) = e.keychain.mint_epoch(tx, &META_STREAM, rng, T0)?;
        e.emit_key_envelopes_to(
            tx,
            &META_STREAM,
            epoch,
            &key,
            T0,
            Some(&under),
            EnvelopeRecipients::DevicesOnly,
        )?;
        Ok((epoch, key))
    })
    .unwrap()
}

/// Whether `n` keeps the key as one for an identity it does not know.
fn is_for_another(n: &mut Node, key_id: [u8; 8]) -> bool {
    let Node { e, db } = n;
    db.with_tx(|tx| Keychain::of_another_identity_tx(tx, &e.known_identities(tx)?, None))
        .unwrap()
        .keys()
        .any(|(_, _, id)| *id == key_id)
}

/// **A replacement that was interrupted and tried again leaves no key out for good**
/// (D10): the maker's later one says what the first key was for. Until then it is out.
#[test]
fn a_replacement_tried_again_settles_the_key_of_the_first_try() {
    let mut n = with_a_restored_vault();
    let laptop = n[LAPTOP].id();
    n[N].revoke(laptop);
    let (_, first) = is_interrupted(&mut n);
    let first = (META_STREAM, stream_key_id(&first));
    settle_with(&mut n, false);
    assert!(!in_the_bundle_of(&mut n, A, N).contains(&first));
    replaces_the_identity(&mut n);
    settle_with(&mut n, false);
    for who in [A, C] {
        assert!(in_the_bundle_of(&mut n, who, N).contains(&first), "{who}");
    }
}

/// **Nor does a key passed on before the replacement was there**, as a pairing grant does:
/// what A says of it there is said of its maker (D10).
#[test]
fn a_key_passed_on_early_is_its_makers_still() {
    let mut n = with_a_restored_vault();
    let key = is_interrupted(&mut n);
    let named = (META_STREAM, stream_key_id(&key.1));
    let (restored, a) = two(&mut n, N, A);
    deliver(&restored.e, &restored.db, &a.e, &mut a.db, false);
    // The joiner has the key from A alone.
    let paired = joiner(&mut n[A], 12);
    n.push(paired);
    let new = n.len() - 1;
    assert!(holds(&n[new], META_STREAM, &key));
    assert!(is_for_another(&mut n[new], named.1));
    settle_with(&mut n, false);
    replaces_the_identity(&mut n);
    settle_with(&mut n, false);
    assert!(in_the_bundle_of(&mut n, new, N).contains(&named));
}

/// **A device removed in the middle of a replacement holds nobody's bundle up.** It will
/// not send another one.
#[test]
fn a_maker_that_was_removed_settles_its_key() {
    let mut n = with_a_restored_vault();
    let (_, key) = is_interrupted(&mut n);
    settle_with(&mut n, false);
    // Said by a member as well, who had it from N.
    let key_id = stream_key_id(&key);
    assert!(is_for_another(&mut n[A], key_id));
    let restored = n[N].id();
    n[A].revoke(restored);
    assert!(!is_for_another(&mut n[A], key_id));
}

/// `who` says that `maker` made the vault-meta key with this id, for the identity its
/// maker moves to next.
fn says_who_made(n: &mut Node, maker: [u8; 16], (epoch, key_id): (u32, [u8; 8])) {
    let by = [maker, n.id()].map(|device_id| KeyHolder { device_id });
    let op = InnerOp::KeyEnvelope(KeyEnvelopePayload {
        stream_id: META_STREAM,
        epoch,
        recipient: Recipient::Device([0xdd; 16]),
        key_id,
        hpke_ciphertext: vec![0; 80],
        held_by: by.to_vec(),
        after: Vec::new(),
        identity: Some([0; 16]),
    });
    let Node { e, db } = n;
    db.with_tx(|tx| e.emit_control_op(tx, &op, T0, None))
        .unwrap();
}

/// **A removed device cannot settle a key by saying that it made it** (D15). It then
/// replaces the identity itself, and C, which was not told that it is removed, seals its
/// bundle to that one.
#[test]
fn a_removed_device_settles_no_key_it_says_it_made() {
    let mut n = with_a_restored_vault();
    let laptop = n[LAPTOP].id();
    n[N].revoke(laptop);
    replaces_the_identity(&mut n);
    // The later copy of the key, for the new identity, names that. C is not sent it.
    hears_up_to_the_replacement(&mut n, C, false);
    let (epoch, key_id) = of_the_replacement(&n);
    let has = n[C].e.keychain.stream_keys_at(&META_STREAM, epoch);
    assert!(has.iter().any(|key| stream_key_id(key) == key_id));
    says_who_made(&mut n[LAPTOP], laptop, (epoch, key_id));
    let stream = EntityRef::new(EntityKind::Stream, META_STREAM);
    while writes_under(&mut n[LAPTOP], META_STREAM).0 <= epoch {
        let Node { e, db } = &mut n[LAPTOP];
        e.apply(db, Command::RotateStreamKey { stream }).unwrap();
    }
    let Node { e, db } = &mut n[LAPTOP];
    let keep_recovery_code = false;
    e.apply(db, Command::RotateIdentity { keep_recovery_code })
        .unwrap();
    let (from, c) = two(&mut n, LAPTOP, C);
    deliver(&from.e, &from.db, &c.e, &mut c.db, false);
    let theirs = n[LAPTOP].e.keychain.identity_id();
    assert_eq!(n[C].e.keychain.identity_id(), theirs);
    assert!(!n[C].e.is_read_bounded(n[C].db.conn(), &laptop).unwrap());
    let got = in_the_bundle_of(&mut n, C, LAPTOP);
    assert!(!got.is_empty());
    assert!(!got.contains(&(META_STREAM, key_id)));
}

/// What `who` does about the bundle `pinned`.
pub(super) fn decides(n: &mut [Node], who: usize, pinned: &Pin) -> Decision {
    let judged = n[who].e.judge_pinned_key_bundle(&n[who].db, pinned);
    settle_pin(&plan_of(&mut n[who]), &judged.unwrap(), &pinned.digest).0
}

/// A key bundle as the relay pins it.
#[derive(PartialEq, Eq)]
pub(super) struct Pin {
    pub(super) bytes: Vec<u8>,
    pub(super) digest: [u8; 32],
}

impl std::ops::Deref for Pin {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}

/// `plan`, as `by` pins it.
pub(super) fn pin(by: &Node, plan: &KeyBundlePlan) -> Pin {
    Pin {
        bytes: by.e.seal_key_bundle(plan).unwrap(),
        digest: plan.digest,
    }
}

/// The bundle `who` would pin.
pub(super) fn pins(n: &mut [Node], who: usize) -> Pin {
    let plan = plan_of(&mut n[who]);
    pin(&n[who], &plan)
}

/// `who` mints the next vault-meta epoch and everybody hears of it. Returns the key.
fn mints_meta(n: &mut [Node], who: usize) -> ([u8; 16], [u8; 8]) {
    let stream = EntityRef::new(EntityKind::Stream, META_STREAM);
    let Node { e, db } = &mut n[who];
    e.apply(db, Command::RotateStreamKey { stream }).unwrap();
    let (_, key) = writes_under(&mut n[who], META_STREAM);
    settle_with(n, false);
    (META_STREAM, stream_key_id(&key))
}

/// **A false word on who made a key keeps it out of a bundle until whoever is named, or
/// whoever said so, is removed**, and keeps no later key out.
#[test]
fn a_false_maker_keeps_a_key_out_until_it_or_the_liar_is_removed() {
    for removed in [C, R] {
        let mut n = with_a_restored_vault();
        let laptop = n[LAPTOP].id();
        n[N].revoke(laptop);
        replaces_the_identity(&mut n);
        settle_with(&mut n, false);
        let (epoch, key_id) = of_the_replacement(&n);
        let named = (META_STREAM, key_id);
        assert!(in_the_bundle_of(&mut n, A, N).contains(&named));
        // R says that C made it, and C never replaces the identity.
        let c = n[C].id();
        says_who_made(&mut n[R], c, (epoch, key_id));
        settle_with(&mut n, false);
        assert!(!in_the_bundle_of(&mut n, A, N).contains(&named));
        let pinned = pins(&mut n, N);
        let later = mints_meta(&mut n, A);
        let got = in_the_bundle_of(&mut n, A, N);
        assert!(got.contains(&later) && !got.contains(&named));
        // N has the key it made in its own, which the others do not replace.
        assert_eq!(decides(&mut n, A, &pinned), Decision::Wait);
        assert_eq!(decides(&mut n, N, &pinned), Decision::Replace);
        let removed = n[removed].id();
        n[A].revoke(removed);
        assert!(in_the_bundle_of(&mut n, A, N).contains(&named));
        assert_eq!(decides(&mut n, A, &pinned), Decision::Replace);
    }
}

/// **A device lost in the middle of a replacement holds the pinned bundle up until it is
/// removed**, where it had pinned one with the key of the first step. The others leave
/// that one in place, and their later keys are in no bundle.
#[test]
fn the_pin_of_a_device_lost_in_a_replacement_is_replaced_once_it_is_removed() {
    let mut n = with_a_restored_vault();
    is_interrupted(&mut n);
    settle_with(&mut n, false);
    let pinned = pins(&mut n, N);
    let later = mints_meta(&mut n, C);
    for who in [A, C] {
        assert_eq!(decides(&mut n, who, &pinned), Decision::Wait, "{who}");
    }
    let lost = n[N].id();
    n[C].revoke(lost);
    settle_with(&mut n, false);
    for who in [A, C] {
        assert_eq!(decides(&mut n, who, &pinned), Decision::Replace, "{who}");
        assert!(in_the_bundle_of(&mut n, who, LAPTOP).contains(&later));
    }
}

/// The ops of `n` but its key envelopes, as a relay has them after a trim.
fn trimmed_ops(n: &Node) -> Vec<Vec<u8>> {
    let sql = "SELECT envelope FROM ops WHERE device_id = ? AND inner_kind != 'key.envelope'
               ORDER BY rowid";
    let mut stmt = n.db.conn().prepare(sql).unwrap();
    let rows = stmt.query_map([&n.id()[..]], |r| r.get(0)).unwrap();
    rows.map(Result::unwrap).collect()
}

/// A vault restored from the recovery code `holder` has, once the relay has nothing but
/// what `from` published: the replacements of the identity and its key bundle.
pub(super) fn from_the_code(n: &mut [Node], holder: usize, from: usize) -> Node {
    let seed = [0x5a; 32];
    let blob = n[holder].e.seal_recovery_blob(&n[holder].db, &seed);
    let (genesis, _) = n[holder].e.keychain.genesis_pair(&n[holder].db).unwrap();
    let code = sunrise_crypto::unseal_recovery_blob(&blob.unwrap(), &seed, &genesis).unwrap();
    let chain = n[from].e.identity_chain_plan(&n[from].db).unwrap().unwrap();
    let bundle = pins(n, from);

    let root = [0x52; 32];
    let mut db = db_root(root);
    let clock = Arc::new(FakeClock(PLMutex::new(T0)));
    let keychain = Keychain::open(
        &mut db,
        VaultRootKey::from_bytes(root),
        clock.as_ref(),
        &SystemRng,
        &IdentitySeed::Recovered(Box::new(code)),
    )
    .unwrap();
    let e = Engine::from_clock(clock, seeded_rng(), Arc::new(keychain));
    e.seed_identity_chain(&mut db, &chain).unwrap();
    e.apply_key_bundle(&mut db, &bundle).unwrap();
    Node { e, db }
}

/// **A vault restored from the code reads what was written under the key of a try that
/// was interrupted**, with its maker gone and the envelopes trimmed (D10). It has the
/// key from the bundle of another member alone.
#[test]
fn a_restore_has_the_key_of_the_first_try() {
    let mut n = with_a_restored_vault();
    let laptop = n[LAPTOP].id();
    n[N].revoke(laptop);
    let key = is_interrupted(&mut n);
    settle_with(&mut n, false);
    let Node { e, db } = &mut n[A];
    let draft = StreamDraft {
        name: "Under the first try".into(),
        ..Default::default()
    };
    let written = e.apply(db, Command::CreateStream(draft)).unwrap().entity;
    replaces_the_identity(&mut n);
    settle_with(&mut n, false);

    let Node { e, mut db } = from_the_code(&mut n, N, A);
    // Twice: some of A's ops come before what certifies it.
    for op in [A, N, A, N].iter().flat_map(|who| trimmed_ops(&n[*who])) {
        let _ = e.apply_remote_all(&mut db, &op);
    }
    let restored = Node { e, db };
    assert!(holds(&restored, META_STREAM, &key));
    let read: bool = restored
        .db
        .conn()
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM streams WHERE stream_id = ?)",
            [&written.bytes()[..]],
            |r| r.get(0),
        )
        .unwrap();
    assert!(read);
}

/// **A removed device does not replace the identity again.** Everybody heard that it was
/// removed and that N replaced the identity. It makes vault-meta epochs of its own, seals
/// each to everybody, and signs another replacement of the first identity under the
/// highest.
#[test]
fn a_removed_device_does_not_replace_the_identity() {
    let mut n = with_a_restored_vault();
    let laptop = n[LAPTOP].id();
    n[N].revoke(laptop);
    // Everybody but the laptop, which goes on as if it had not been told.
    settle_with(&mut n[1..], false);
    let ours = n[N].e.keychain.identity_id();
    for member in &n[1..] {
        let Node { e, db } = member;
        assert!(e.is_read_bounded(db.conn(), &laptop).unwrap());
        assert_eq!(e.keychain.identity_id(), ours);
    }
    let Node { e, db } = &mut n[LAPTOP];
    let stream = EntityRef::new(EntityKind::Stream, META_STREAM);
    for _ in 0..6 {
        e.apply(db, Command::RotateStreamKey { stream }).unwrap();
    }
    let keep_recovery_code = false;
    e.apply(db, Command::RotateIdentity { keep_recovery_code })
        .unwrap();
    let theirs = e.keychain.identity_id();
    for i in 1..n.len() {
        let (from, to) = two(&mut n, LAPTOP, i);
        deliver(&from.e, &from.db, &to.e, &mut to.db, false);
        let head = n[i].e.current_identity(n[i].db.conn()).unwrap().identity_id;
        assert_ne!(head, theirs, "member {i} moved to the laptop's identity");
        assert_eq!(head, ours, "member {i}");
    }
}
