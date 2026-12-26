//! What a device is sent when its build may be older than `held_by` (issue
//! #1550, ADR-0041 §Decision 4): `core-v0.2.0` credits a key to whoever sent
//! it and nobody else. The sender cannot tell, so it sends every device what
//! that one can be trusted with. Each case runs against both builds.

use super::*;

/// B, taken back by A once `set_up` has run, on each build. The keys of both
/// domains are sound before it; `check` gets what `set_up` returned.
fn each_build<T>(set_up: impl Fn(&mut Vec<Node>) -> T, check: impl Fn(&mut Vec<Node>, T)) {
    for older in [false, true] {
        let mut n = b_and_r_revoked();
        n[B].is_older_build(older);
        let planted = set_up(&mut n);
        let b = n[B].id();
        n[A].withdraw(b);
        settle_with(&mut n, false);
        assert_eq!(deferred_rows(&n[B].db), 0);
        check(&mut n, planted);
    }
}

/// `(stream, epoch, R's key)`.
type Planted = Vec<([u8; 16], u32, StreamKey)>;

const DOMAINS: [[u8; 16]; 2] = [PRIVATE_DOMAIN_BYTES, META_STREAM];

/// R plants a key in both domains, `above` the live epoch, with an id that
/// sorts below the live key's.
fn plant_in_both(n: &mut [Node], above: u32) -> Planted {
    let mut planted = Vec::new();
    for stream in DOMAINS {
        let (live, honest) = writes_under(&mut n[A], stream);
        let key = ground_below(&honest, 0x5a);
        let (r, a) = two(n, R, A);
        plant(r, a, stream, live + above, &key);
        planted.push((stream, live + above, key));
    }
    planted
}

/// A task and a vault-meta op R wrote, under its own keys. R stands in for a
/// device that was handed them and had not heard.
struct Written {
    task: EntityRef,
    meta: Vec<u8>,
}

fn write_in_both(n: &mut [Node]) -> Written {
    let task = n[R].write("under R's key");
    let (r, a) = two(n, R, A);
    let op = InnerOp::DeviceFeatures(crate::control_op::DeviceFeaturesPayload {
        features: Vec::new(),
        unknown: std::collections::BTreeMap::default(),
    });
    r.db.with_tx(|tx| r.e.emit_control_op(tx, &op, T0, None))
        .unwrap();
    let meta = last_meta_op(r);
    deliver(&r.e, &r.db, &a.e, &mut a.db, false);
    assert!(a.reads(task) && all_envs(&a.db).contains(&meta));
    Written { task, meta }
}

/// **A key R planted beside the honest one at the live epoch is not sent**, so
/// B writes under the honest one whatever its build.
#[test]
fn a_planted_key_beside_the_live_one_is_not_sent() {
    each_build(
        |n| plant_in_both(n, 0),
        |n, planted| {
            for (stream, epoch, _) in planted {
                let honest = writes_under(&mut n[A], stream);
                assert_eq!(honest.0, epoch, "nothing was minted for it");
                assert_eq!(writes_under(&mut n[B], stream), honest);
                assert_eq!(n[B].e.keychain.stream_keys_at(&stream, epoch), [honest.1]);
            }
        },
    );
}

/// **Nor is one planted above the live epoch**, which an older build would
/// take for the live one. B writes at the epoch below, which R holds no key of.
#[test]
fn a_planted_key_above_the_live_one_is_not_sent() {
    each_build(
        |n| plant_in_both(n, 3),
        |n, planted| {
            for (stream, epoch, _) in planted {
                assert!(n[B].e.keychain.stream_keys_at(&stream, epoch).is_empty());
                let (at, key) = writes_under(&mut n[B], stream);
                assert_eq!(at, epoch - 3);
                assert!(!n[R].e.keychain.stream_keys_at(&stream, at).contains(&key));
            }
        },
    );
}

/// **Where something was written under the key, it is sent with a newer epoch
/// above it.** B reads what was written and writes above it, on both builds.
#[test]
fn a_planted_key_something_was_written_under_is_sent_once_superseded() {
    each_build(
        |n| (plant_in_both(n, 3), write_in_both(n)),
        |n, (planted, written)| {
            assert!(n[B].reads(written.task));
            assert!(all_envs(&n[B].db).contains(&written.meta));
            for (stream, epoch, key) in planted {
                assert_eq!(n[B].e.keychain.stream_keys_at(&stream, epoch), [key]);
                writes_above(n, stream, epoch);
            }
        },
    );
}

/// B and A both write at the epoch after `epoch`, under one key R does not
/// hold.
fn writes_above(n: &mut [Node], stream: [u8; 16], epoch: u32) {
    let (at, live) = writes_under(&mut n[B], stream);
    assert_eq!(at, epoch + 1);
    assert_eq!(writes_under(&mut n[A], stream), (at, live.clone()));
    assert!(!n[R].e.keychain.stream_keys_at(&stream, at).contains(&live));
}

/// **On the vault-meta stream a key beside a sound one is never sent**, because
/// a build that ignores `held_by` could fall back on its epoch. What was written
/// under it stays unread on B, as it did before #1550. On an ordinary Stream,
/// where nothing falls back, B reads it.
#[test]
fn a_vault_meta_key_beside_a_sound_one_is_never_sent() {
    each_build(
        |n| (plant_in_both(n, 0), write_in_both(n)),
        |n, (planted, written)| {
            let (_, private, _) = planted[0];
            let (_, meta, _) = planted[1];
            assert!(n[B].reads(written.task));
            writes_above(n, PRIVATE_DOMAIN_BYTES, private);

            assert!(!all_envs(&n[B].db).contains(&written.meta));
            let honest = writes_under(&mut n[A], META_STREAM);
            assert_eq!(honest.0, meta, "nothing was minted for it");
            assert_eq!(writes_under(&mut n[B], META_STREAM), honest);
            assert_eq!(
                n[B].e.keychain.stream_keys_at(&META_STREAM, meta),
                [honest.1]
            );
        },
    );
}

/// **A pairing gives an older joiner nothing of R's to write under**, in the
/// grant or in the envelopes its certificate brings.
#[test]
fn an_older_joiner_never_writes_under_a_planted_key() {
    for above in [0, 3] {
        for older in [false, true] {
            let mut n = b_and_r_revoked();
            let planted = plant_in_both(&mut n, above);
            let new = joiner(&mut n[A], 9);
            new.is_older_build(older);
            n.push(new);
            settle_with(&mut n, false);
            let new = n.len() - 1;
            for (stream, _, key) in planted {
                let live = writes_under(&mut n[A], stream);
                assert_ne!(live.1, key);
                assert_eq!(writes_under(&mut n[new], stream), live);
            }
        }
    }
}
