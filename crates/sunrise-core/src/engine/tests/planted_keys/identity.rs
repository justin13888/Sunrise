//! Keys that belong to an account identity a device has not heard of (#1600,
//! ADR-0041 §Decision 4). The identity it knows is one a removed device can hold,
//! so nothing it seals to that identity carries such a key.
//!
//! The founding device is lost. A vault restored from the recovery code, N,
//! revokes it and replaces the identity, which mints every Stream again. The relay
//! gives C the new keys and keeps the reason from it.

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
