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

/// The founding device, which holds `ID_D_priv`.
const LAPTOP: usize = FOUNDER;
const C: usize = B;
const N: usize = 4;
const STREAMS: [[u8; 16]; 2] = [META_STREAM, PRIVATE_DOMAIN_BYTES];

/// What the relay keeps from C of what N wrote.
#[derive(Clone, Copy, PartialEq, Debug)]
enum KeptBack {
    RevocationAndTransition,
    Transition,
}

/// `account(4)` and a vault that holds the identity too, as a recovery leaves one.
fn with_a_restored_vault() -> Vec<Node> {
    let mut n = account(4);
    let clock = Arc::new(FakeClock(PLMutex::new(T0)));
    let mut restored = Node {
        e: engine_random_keys(ROOT, [9; 32], clock),
        db: db_root(ROOT),
    };
    let plan = plan_of(&mut n[LAPTOP]);
    let bundle = n[LAPTOP].e.seal_key_bundle(&plan).unwrap();
    restored
        .e
        .apply_key_bundle(&mut restored.db, &bundle)
        .unwrap();
    restored.e.publish_device_cert(&mut restored.db).unwrap();
    restored.e.advertise_features(&mut restored.db).unwrap();
    n.push(restored);
    settle_with(&mut n, false);
    n
}

/// Everything N wrote but the ops of `kinds`, in its order.
fn pass_but(n: &mut [Node], to: usize, kinds: &[&str]) {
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

/// N removes the laptop and replaces the identity, and C is sent the keys N made
/// then and not what `kept` says. Returns those keys.
fn removed_unheard(n: &mut [Node], kept: KeptBack) -> Vec<([u8; 16], (u32, StreamKey))> {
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
fn in_the_bundle_of(n: &mut [Node], who: usize, opens: usize) -> Vec<([u8; 16], [u8; 8])> {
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
    let transition: (i64, i64) = n[N]
        .db
        .conn()
        .query_row(
            "SELECT o.seq, t.meta_epoch FROM ops o, identity_transitions t
             WHERE o.device_id = t.emitter_device_id AND o.target_id = t.to_identity_id
             ORDER BY o.seq DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let before: Vec<Vec<u8>> = {
        let conn = n[N].db.conn();
        let sql = "SELECT envelope FROM ops WHERE device_id = ? AND seq < ?
                     AND stream_id = ? AND inner_kind != 'identity.transition' ORDER BY seq";
        let mut stmt = conn.prepare(sql).unwrap();
        let id = n[N].id();
        let args = params![&id[..], transition.0, &META_STREAM[..]];
        let rows = stmt.query_map(args, |r| r.get(0)).unwrap();
        rows.map(Result::unwrap).collect()
    };
    let Node { e, db } = &mut n[C];
    for op in before {
        let _ = e.apply_remote_all(db, &op);
    }
    let epoch = u32::try_from(transition.1).unwrap();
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
fn replaces_the_identity(n: &mut [Node]) {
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
fn is_interrupted(n: &mut [Node]) -> (u32, StreamKey) {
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

/// **Nor does a key passed on before the replacement was there**: what A says of it is
/// said of its maker (D10).
#[test]
fn a_key_passed_on_early_is_its_makers_still() {
    let mut n = with_a_restored_vault();
    let laptop = n[LAPTOP].id();
    n[N].revoke(laptop);
    settle_with(&mut n, false);
    let key = is_interrupted(&mut n);
    let named = (META_STREAM, stream_key_id(&key.1));
    let (restored, a) = two(&mut n, N, A);
    deliver(&restored.e, &restored.db, &a.e, &mut a.db, false);
    // C has the key from A alone.
    let c = n[C].id();
    forget_sent_to(&n[A], c);
    n[C].publish_cert();
    let (c, a) = two(&mut n, C, A);
    deliver(&c.e, &c.db, &a.e, &mut a.db, false);
    deliver(&a.e, &a.db, &c.e, &mut c.db, false);
    assert!(holds(&n[C], META_STREAM, &key), "A sent it");
    assert!(!in_the_bundle_of(&mut n, C, N).contains(&named));
    replaces_the_identity(&mut n);
    settle_with(&mut n, false);
    assert!(in_the_bundle_of(&mut n, C, N).contains(&named));
}

/// **A device removed in the middle of a replacement holds nobody's bundle up.** It will
/// not send another one.
#[test]
fn a_maker_that_was_removed_settles_its_key() {
    let mut n = with_a_restored_vault();
    let (_, key) = is_interrupted(&mut n);
    settle_with(&mut n, false);
    // Said by a member as well, who had it from N.
    let named = (META_STREAM, 0, stream_key_id(&key));
    let told = |n: &mut Node| {
        let Node { e, db } = n;
        db.with_tx(|tx| {
            let known = e.known_identities(tx)?;
            Keychain::of_another_identity_tx(tx, &known, None)
        })
        .unwrap()
        .keys()
        .any(|(_, _, id)| *id == named.2)
    };
    assert!(told(&mut n[A]));
    let restored = n[N].id();
    n[A].revoke(restored);
    assert!(!told(&mut n[A]));
}

/// The ops of `n` but its key envelopes, as a relay has them after a trim.
fn trimmed_ops(n: &Node) -> Vec<Vec<u8>> {
    let sql = "SELECT envelope FROM ops WHERE device_id = ? AND inner_kind != 'key.envelope'
               ORDER BY rowid";
    let mut stmt = n.db.conn().prepare(sql).unwrap();
    let rows = stmt.query_map([&n.id()[..]], |r| r.get(0)).unwrap();
    rows.map(Result::unwrap).collect()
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

    let seed = [0x5a; 32];
    let blob = n[N].e.seal_recovery_blob(&n[N].db, &seed).unwrap();
    let (genesis, _) = n[N].e.keychain.genesis_pair(&n[N].db).unwrap();
    let code = sunrise_crypto::unseal_recovery_blob(&blob, &seed, &genesis).unwrap();
    let chain = n[A].e.identity_chain_plan(&n[A].db).unwrap().unwrap();
    let plan = plan_of(&mut n[A]);
    let bundle = n[A].e.seal_key_bundle(&plan).unwrap();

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
