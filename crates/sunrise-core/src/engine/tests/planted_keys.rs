//! Keys a cut-off device plants, and every path that could carry one on
//! (issue #1550, ADR-0041 §Decision 4).
//!
//! R is revoked for good. It holds the genesis keys, so it can still seal a
//! `key_envelope` any member opens, and hand an honest device a key of its own
//! choosing at any epoch. The honest device keeps such a key to read with. What
//! these tests ask is that no honest device ever *writes* under one, however
//! many honest devices passed it on.
//!
//! Keys are random throughout ([`Node`]), so a key a device was not sent is one
//! it cannot open.

use super::*;
use crate::unlock::IdentitySeed;
use sunrise_domain::PRIVATE_DOMAIN_BYTES;

mod adversary;

const FOUNDER: usize = 0;
const A: usize = 1;
const B: usize = 2;
const R: usize = 3;

/// R seals `key` to `to` as the key of `(stream, epoch)`, under the genesis
/// vault-meta key it was never denied. R keeps the key too.
fn plant(r: &mut Node, to: &mut Node, stream: [u8; 16], epoch: u32, key: &StreamKey) {
    let genesis = r.e.keychain.stream_keys_at(&META_STREAM, 1)[0].clone();
    let op = InnerOp::KeyEnvelope(KeyEnvelopePayload {
        stream_id: stream,
        epoch,
        recipient: Recipient::Device(to.id()),
        key_id: stream_key_id(key),
        hpke_ciphertext: r
            .e
            .keychain
            .seal_key_envelope(
                &to.e.keychain.device_dh_pub(),
                &stream,
                epoch,
                key,
                r.e.rng.as_ref(),
            )
            .unwrap(),
        held_by: Vec::new(),
    });
    let (e, rng) = (&r.e, r.e.rng.as_ref());
    r.db.with_tx(|tx| {
        e.keychain
            .absorb_stream_key(tx, &stream, epoch, key, KeySource::Local, rng, T0)?;
        e.emit_control_op(tx, &op, T0, Some(&(1, genesis.clone())))
    })
    .unwrap();
    let env: Vec<u8> =
        r.db.conn()
            .query_row(
                "SELECT envelope FROM ops WHERE device_id = ? AND stream_id = ?
                 ORDER BY seq DESC LIMIT 1",
                params![&e.keychain.device_id()[..], &META_STREAM[..]],
                |row| row.get(0),
            )
            .unwrap();
    to.e.apply_remote_all(&mut to.db, &env).unwrap();
}

/// A key whose id sorts below `honest`'s: what a device tie-breaking on the
/// key id prefers, and what anyone can grind. `salt` makes two of them differ.
fn ground_below(honest: &StreamKey, salt: u8) -> StreamKey {
    (0..u32::MAX)
        .map(|n| {
            let mut bytes = [salt; 32];
            bytes[..4].copy_from_slice(&n.to_be_bytes());
            StreamKey::from_bytes(bytes)
        })
        .find(|k| stream_key_id(k) < stream_key_id(honest))
        .unwrap()
}

/// The key `n` would seal its next write on `stream` under, minting as a write
/// does.
fn writes_under(n: &mut Node, stream: [u8; 16]) -> (u32, StreamKey) {
    let e = &n.e;
    n.db.with_tx(|tx| e.ensure_stream_epoch(tx, &stream, T0))
        .unwrap()
}

fn plan_of(n: &mut Node) -> super::super::key_bundle::KeyBundlePlan {
    n.e.key_bundle_plan(&mut n.db).unwrap().unwrap()
}

/// Founder, A, B and R, after A revoked B and R and everyone heard.
fn b_and_r_revoked() -> Vec<Node> {
    let mut n = account(4);
    let (b, r) = (n[B].id(), n[R].id());
    n[A].revoke(b);
    n[A].revoke(r);
    settle(&mut n);
    n
}

// ---------------------------------------------------------------------------
// Below the genesis (D1)
// ---------------------------------------------------------------------------

/// **No stream has an epoch below the genesis**, so an envelope naming one is
/// refused before anything is written, whoever it is addressed to.
#[test]
fn an_envelope_below_the_genesis_epoch_is_refused() {
    let mut n = b_and_r_revoked();
    let key = StreamKey::from_bytes([7; 32]);
    let (r, a) = two(&mut n, R, A);
    for stream in [META_STREAM, PRIVATE_DOMAIN_BYTES, [0x77; 16]] {
        plant(r, a, stream, 0, &key);
        assert!(a.e.keychain.stream_keys_at(&stream, 0).is_empty());
    }
    let hints: i64 =
        a.db.conn()
            .query_row(
                "SELECT count(*) FROM key_envelope_recipients WHERE epoch = 0",
                [],
                |row| row.get(0),
            )
            .unwrap();
    assert_eq!(hints, 0);
}

/// **A key an older build absorbed below the genesis decides nothing.** The
/// backfill is still sealed under the genesis the reinstated device holds, the
/// stray key is neither passed on nor written under, and it still opens what
/// was sealed under it.
#[test]
fn a_key_an_older_build_absorbed_below_the_genesis_is_only_read_with() {
    let mut n = b_and_r_revoked();
    let stray = StreamKey::from_bytes([7; 32]);
    let lone = [0x77; 16];
    for stream in [META_STREAM, lone] {
        absorb(&mut n[A], &stream, 0, &stray);
    }
    let b = n[B].id();
    n[A].withdraw(b);
    let since = n[A].write("written since");
    settle(&mut n);

    assert_eq!(deferred_rows(&n[B].db), 0);
    assert!(n[B].reads(since));
    let mut want = n[A].held();
    want.retain(|(_, epoch)| *epoch > 0);
    assert_eq!(n[B].held(), want);

    assert_eq!(
        n[A].e.keychain.stream_keys_at(&lone, 0),
        std::slice::from_ref(&stray)
    );
    let (epoch, key) = writes_under(&mut n[A], lone);
    assert_eq!(epoch, 1);
    assert_ne!(key, stray);
}

// ---------------------------------------------------------------------------
// Passed on by an honest device (D2)
// ---------------------------------------------------------------------------

/// **A key R planted beside the honest one at the live epoch is not one the
/// reinstated device writes under**, though its id sorts first and A sent it.
/// B still holds it, so what was sealed under it opens.
#[test]
fn a_backfill_does_not_make_a_planted_key_at_the_live_epoch_writable() {
    let mut n = b_and_r_revoked();
    for stream in [PRIVATE_DOMAIN_BYTES, META_STREAM] {
        let (epoch, honest) = writes_under(&mut n[A], stream);
        let planted = ground_below(&honest, 0x5a);
        let (r, a) = two(&mut n, R, A);
        plant(r, a, stream, epoch, &planted);
    }
    let b = n[B].id();
    n[A].withdraw(b);
    // R holds only its own key at that epoch, so it refuses an op under the
    // other one where a device with neither would keep it for later.
    settle_with(&mut n, false);
    assert_eq!(deferred_rows(&n[B].db), 0);

    for stream in [PRIVATE_DOMAIN_BYTES, META_STREAM] {
        let (epoch, honest) = writes_under(&mut n[A], stream);
        assert_eq!(writes_under(&mut n[B], stream), (epoch, honest));
        assert_eq!(n[B].e.keychain.stream_keys_at(&stream, epoch).len(), 2);
    }
}

/// **A key R planted above the live epoch is superseded, not written under.**
/// On an ordinary stream B mints above it and hands the epoch to the others and
/// not to R. On the vault-meta stream, which never mints on a write, B stays on
/// the honest epoch below.
#[test]
fn a_backfill_does_not_make_a_planted_highest_epoch_writable() {
    let mut n = b_and_r_revoked();
    let planted = StreamKey::from_bytes([9; 32]);
    let live = writes_under(&mut n[A], PRIVATE_DOMAIN_BYTES).0;
    let meta = writes_under(&mut n[A], META_STREAM);
    let (r, a) = two(&mut n, R, A);
    plant(r, a, PRIVATE_DOMAIN_BYTES, live + 3, &planted);
    plant(r, a, META_STREAM, meta.0 + 3, &planted);
    let b = n[B].id();
    n[A].withdraw(b);
    settle(&mut n);

    assert_eq!(writes_under(&mut n[B], META_STREAM), meta);
    let task = n[B].write("written by the reinstated device");
    settle(&mut n);
    assert!(n[A].reads(task) && n[FOUNDER].reads(task));
    assert!(!n[R].reads(task), "R opens nothing written since");
    // One epoch was minted for it, not one per device that could have.
    assert_eq!(n[A].held(), n[B].held());
    assert_eq!(writes_under(&mut n[A], PRIVATE_DOMAIN_BYTES).0, live + 4);
}

/// **A device that passed a key on before it heard its sender was cut off
/// does no harm either.** The founder has not heard that R is revoked when R
/// plants a key with it and it backfills a new device. Once the new device
/// hears, it treats the key as R's.
#[test]
fn a_key_passed_on_before_the_revocation_was_heard_is_not_written_under() {
    let mut n = account(4);
    let r_id = n[R].id();
    n[A].revoke(r_id);
    let planted = StreamKey::from_bytes([9; 32]);
    let (r, founder) = two(&mut n, R, FOUNDER);
    plant(r, founder, PRIVATE_DOMAIN_BYTES, 30, &planted);
    // Paired by A, so its own payload does not hold the key.
    let j = joiner(&mut n[A], 9);
    n.push(j);
    let new = n.len() - 1;
    let (founder, j) = two(&mut n, FOUNDER, new);
    trust(&founder.e, &mut founder.db, &j.e);
    trust(&j.e, &mut j.db, &founder.e);
    deliver(&founder.e, &founder.db, &j.e, &mut j.db, true);
    assert_eq!(
        j.e.keychain.stream_keys_at(&PRIVATE_DOMAIN_BYTES, 30),
        std::slice::from_ref(&planted),
        "the founder sent the new device R's key"
    );
    // Not strict: the others know the new device once its certificate reaches
    // them, which may be after its first op does.
    settle_with(&mut n, false);

    let task = n[new].write("written once R was gone");
    settle_with(&mut n, false);
    assert!(n[A].reads(task) && n[FOUNDER].reads(task));
    assert!(!n[R].reads(task));
}

// ---------------------------------------------------------------------------
// The other paths a key travels by
// ---------------------------------------------------------------------------

/// **A pairing grant leaves the joiner nothing of R's to write under**, since
/// it is not told who delivered a key. The Stream whose highest epoch is R's
/// gets a new one above it, and a second grant mints nothing more. R's key below
/// it still travels, to read with. On the vault-meta stream, whose live epoch
/// can fall back to a lower one, it does not.
#[test]
fn a_pairing_grant_carries_only_keys_the_sponsor_would_write_under() {
    let mut n = b_and_r_revoked();
    let lone = [0x77; 16];
    let (private, honest) = writes_under(&mut n[A], PRIVATE_DOMAIN_BYTES);
    let (meta, meta_key) = writes_under(&mut n[A], META_STREAM);
    let below = writes_under(&mut n[A], lone).0;
    let planted = [
        (PRIVATE_DOMAIN_BYTES, private, ground_below(&honest, 1)),
        (META_STREAM, meta, ground_below(&meta_key, 2)),
        (META_STREAM, meta + 2, StreamKey::from_bytes([3; 32])),
        (META_STREAM, 1, ground_below(&meta_key, 6)),
        (lone, below + 3, StreamKey::from_bytes([4; 32])),
    ];
    let (r, a) = two(&mut n, R, A);
    for (stream, epoch, key) in &planted {
        plant(r, a, *stream, *epoch, key);
    }
    absorb(a, &lone, 0, &StreamKey::from_bytes([5; 32]));

    let keys = a.e.pairing_stream_keys(&mut a.db).unwrap();
    for (stream, epoch, key) in &planted {
        let carried = keys[stream].values().any(|k| k == key.as_bytes());
        assert_eq!(carried, *stream == lone, "epoch {epoch}");
    }
    let live = |stream| keys[stream].last_key_value().map(|(e, k)| (*e, *k));
    assert_eq!(
        live(&PRIVATE_DOMAIN_BYTES),
        Some((private, *honest.as_bytes()))
    );
    assert_eq!(live(&META_STREAM), Some((meta, *meta_key.as_bytes())));
    assert_eq!(live(&lone).unwrap().0, below + 4);
    assert!(!keys[&lone].contains_key(&0));
    assert_eq!(a.e.pairing_stream_keys(&mut a.db).unwrap(), keys);
}

/// The key bundle leaves out a key R delivered, whichever honest device the
/// publisher had it from, and one below the genesis.
#[test]
fn a_key_bundle_leaves_out_a_planted_key_an_honest_device_passed_on() {
    let mut n = b_and_r_revoked();
    let (epoch, honest) = writes_under(&mut n[A], PRIVATE_DOMAIN_BYTES);
    let planted = ground_below(&honest, 0x5a);
    let (r, a) = two(&mut n, R, A);
    plant(r, a, PRIVATE_DOMAIN_BYTES, epoch, &planted);
    let b = n[B].id();
    n[A].withdraw(b);
    settle_with(&mut n, false);
    absorb(&mut n[B], &PRIVATE_DOMAIN_BYTES, 0, &planted);

    let plan = plan_of(&mut n[B]);
    assert!(plan.keys.iter().any(|k| k.key == honest));
    assert!(plan.keys.iter().all(|k| k.key != planted));
}

/// **A bundle an older build published with a key below the genesis still
/// restores the account.** That key alone is left out.
#[test]
fn a_bundle_naming_an_epoch_below_the_genesis_gives_the_other_keys() {
    let mut n = account(2);
    let stray = StreamKey::from_bytes([7; 32]);
    let mut plan = plan_of(&mut n[A]);
    let carried = plan.keys.len();
    plan.keys.push(sunrise_crypto::BundledKey {
        stream_id: PRIVATE_DOMAIN_BYTES,
        epoch: 0,
        key: stray,
    });
    let bytes = n[A].e.seal_key_bundle(&plan).unwrap();
    let clock = Arc::new(FakeClock(PLMutex::new(T0)));
    let restored = engine_random_keys(ROOT, [9; 32], clock);
    let mut db = db_root(ROOT);
    let (applied, _) = restored.apply_key_bundle(&mut db, &bytes).unwrap();
    assert_eq!(applied.absorbed, carried);
    assert!(restored
        .keychain
        .stream_keys_at(&PRIVATE_DOMAIN_BYTES, 0)
        .is_empty());
}

/// **A vault restored from a re-issued recovery blob writes and backfills under
/// the account's own genesis key** (D3). The blob hands over every vault-meta
/// key at the genesis epoch, and the restored vault stores them all in the same
/// millisecond with no sender, so only their order says which is which.
#[test]
fn a_restored_vault_keeps_the_accounts_genesis_key_over_a_planted_one() {
    let open = |root: [u8; 32], seed: &IdentitySeed| {
        let mut db = db_root(root);
        let clock = Arc::new(FakeClock(PLMutex::new(T0)));
        let root = VaultRootKey::from_bytes(root);
        let kc = Keychain::open(&mut db, root, clock.as_ref(), &SystemRng, seed).unwrap();
        let e = Engine::from_clock(clock, seeded_rng(), Arc::new(kc));
        e.ensure_base_epochs(&mut db).unwrap();
        (e, db)
    };
    let (e, mut db) = open([0x61; 32], &IdentitySeed::Own);
    let genesis = e.keychain.stream_keys_at(&META_STREAM, 1)[0].clone();
    let planted = ground_below(&genesis, 0x5a);
    let source = KeySource::Envelope { sender: [0xee; 16] };
    db.with_tx(|tx| {
        e.keychain
            .absorb_stream_key(tx, &META_STREAM, 1, &planted, source, e.rng.as_ref(), T0)
    })
    .unwrap();
    e.apply(
        &mut db,
        Command::RotateIdentity {
            keep_recovery_code: true,
        },
    )
    .unwrap();

    let blob = e.seal_recovery_blob(&db, &[0x5a; 32]).unwrap();
    let (account, _) = e.keychain.genesis_pair(&db).unwrap();
    let payload = sunrise_crypto::unseal_recovery_blob(&blob, &[0x5a; 32], &account).unwrap();
    assert_eq!(payload.meta_genesis_keys.len(), 2, "both keys still travel");
    let (restored, mut rdb) = open([0x62; 32], &IdentitySeed::Recovered(Box::new(payload)));
    let (seal, live) = rdb
        .with_tx(|tx| {
            Ok((
                restored.keychain.meta_genesis_tx(tx)?,
                restored.keychain.current_stream_key_tx(tx, &META_STREAM)?,
            ))
        })
        .unwrap();
    assert_eq!(seal, Some((1, genesis.clone())));
    assert_eq!(live, Some((1, genesis)));
}
