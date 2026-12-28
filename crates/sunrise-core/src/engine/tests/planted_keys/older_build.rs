//! What a device is sent when its build may be older than `held_by` (issue
//! #1550, ADR-0041 §Decision 4): `core-v0.2.0` credits a key to whoever sent
//! it and nobody else. The sender cannot tell, so it sends every device what
//! that one can be trusted with. Each case runs against both builds.

use super::unheard::holds;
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

/// A task and a vault-meta op the founder wrote under R's keys, as a device
/// that was sent them and had not heard.
struct Written {
    task: EntityRef,
    meta: Vec<u8>,
}

fn write_in_both(n: &mut [Node], planted: &Planted) -> Written {
    let r = n[R].id();
    let (founder, a) = two(n, FOUNDER, A);
    let (e, rng) = (&founder.e, founder.e.rng.as_ref());
    let op = InnerOp::DeviceFeatures(crate::control_op::DeviceFeaturesPayload {
        features: e.features.iter().map(|f| f.id.to_owned()).collect(),
        unknown: std::collections::BTreeMap::default(),
    });
    let bound = "device_read_bounds WHERE device_id = ?";
    let heard_at: i64 = founder
        .db
        .conn()
        .query_row(
            &format!("SELECT first_bound_at_ms FROM {bound}"),
            [&r[..]],
            |row| row.get(0),
        )
        .unwrap();
    founder
        .db
        .conn()
        .execute(&format!("DELETE FROM {bound}"), [&r[..]])
        .unwrap();
    founder
        .db
        .with_tx(|tx| {
            for (stream, epoch, key) in planted {
                let source = KeySource::Envelope { sender: r };
                e.keychain
                    .absorb_stream_key(tx, stream, *epoch, key, source, rng, T0)?;
                // A modified client says that it can be relied on.
                let (id, own) = (stream_key_id(key), [KeyHolder { device_id: r }]);
                e.keychain
                    .record_key_holders(tx, stream, *epoch, id, &own, &r)?;
            }
            e.emit_control_op(tx, &op, T0, None)
        })
        .unwrap();
    let meta = last_meta_op(founder);
    let task = founder.write("under R's key");
    founder
        .db
        .conn()
        .execute(
            "INSERT INTO device_read_bounds (device_id, first_bound_at_ms) VALUES (?, ?)",
            params![&r[..], heard_at],
        )
        .unwrap();
    deliver(&founder.e, &founder.db, &a.e, &mut a.db, false);
    assert!(a.reads(task) && all_envs(&a.db).contains(&meta));
    let under = |env: &[u8], key| {
        sunrise_crypto::open_envelope_unverified(&decode_envelope(env).unwrap(), key).is_ok()
    };
    assert!(under(&meta, &planted[1].2));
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
/// above it.** B reads what was written and writes above it, on both builds. On
/// the vault-meta stream that holds beside the account's own key too, though a
/// build that ignores `held_by` can fall back to a lower epoch there: whoever
/// sends the key sends one above it in the same breath.
#[test]
fn a_planted_key_something_was_written_under_is_sent_once_superseded() {
    for above in [0, 3] {
        each_build(
            |n| {
                let planted = plant_in_both(n, above);
                let written = write_in_both(n, &planted);
                (planted, written)
            },
            |n, (planted, written)| {
                assert!(n[B].reads(written.task));
                assert!(all_envs(&n[B].db).contains(&written.meta));
                for (stream, epoch, key) in planted {
                    assert!(holds(&n[B], stream, &(epoch, key)));
                    writes_above(n, stream, epoch);
                }
            },
        );
    }
}

/// B and A both write at the epoch after `epoch`, under one key R does not
/// hold.
fn writes_above(n: &mut [Node], stream: [u8; 16], epoch: u32) {
    let (at, live) = writes_under(&mut n[B], stream);
    assert_eq!(at, epoch + 1);
    assert_eq!(writes_under(&mut n[A], stream), (at, live.clone()));
    assert!(!n[R].e.keychain.stream_keys_at(&stream, at).contains(&live));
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
