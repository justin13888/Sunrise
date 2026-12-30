//! Which of several replacements of one account identity a device follows (ADR-0089).
//!
//! The laptop was removed and holds the secret of the identity that N replaced. It signs
//! a replacement of its own, and chooses everything in it: the vault-meta epoch, the
//! time and the roster.

use super::super::identity_rotation::{apply_control_at, build_transition};
use super::identity::{hears_up_to_the_replacement, restored_beside, with_a_restored_vault, N};
use super::*;
use crate::alerts::SecurityEventKind as K;
use rand::seq::SliceRandom;
use rand::SeedableRng;

const LAPTOP: usize = FOUNDER;
/// What orders above everything an honest device writes in these tests.
const HIGH: (u32, u64) = (90, T0 + 60_000);
const LOW: (u32, u64) = (2, T0 + 1);

/// A replacement of the identity, as a device hears of it.
#[derive(Clone)]
struct Replaced {
    op: InnerOp,
    to: [u8; 16],
    by: [u8; 16],
    at: (u32, u64),
}

/// The laptop at 0, `paired` devices that it paired, and N after them.
fn devices(paired: u8) -> Vec<Node> {
    restored_beside(paired + 1)
}

fn replaces(n: &[Node], by: usize, keeps: &[usize], at: (u32, u64)) -> Replaced {
    replaces_and(n, by, keeps, &[], at, false)
}

/// `by` replaces the first identity, keeping `keeps` and the devices of `others`, and
/// carrying it to the recovery code if `carry`.
fn replaces_and(
    n: &[Node],
    by: usize,
    keeps: &[usize],
    others: &[Engine],
    at: (u32, u64),
    carry: bool,
) -> Replaced {
    let roster: Vec<&Engine> = keeps.iter().map(|i| &n[*i].e).chain(others).collect();
    let (op, to) = build_transition(&n[by].e, &roster, carry, T0);
    let by = n[by].id();
    Replaced { op, to, by, at }
}

fn hears(n: &mut Node, what: &Replaced) {
    let at = Hlc::at(what.at.1);
    apply_control_at(&n.e, &mut n.db, &what.op, &what.by, at, what.at.0);
}

fn head(n: &Node) -> [u8; 16] {
    n.e.current_identity(n.db.conn()).unwrap().identity_id
}

/// Everything each of `who` wrote reaches the others, their words among it.
fn talk(n: &mut [Node], who: &[usize]) {
    for _ in 0..3 {
        for (i, j) in who.iter().flat_map(|i| who.iter().map(move |j| (*i, *j))) {
            if i != j {
                let (from, to) = two(n, i, j);
                deliver(&from.e, &from.db, &to.e, &mut to.db, false);
            }
        }
    }
}

fn says(n: &mut Node, who: &[u8; 16], seq: u64, first: [u8; 16], follows: [u8; 16]) {
    let word = crate::control_op::IdentityFollowPayload {
        from_identity_id: first,
        to_identity_id: follows,
        unknown: sunrise_domain::Unknowns::new(),
    };
    let e = &n.e;
    n.db.with_tx(|tx| e.hear_follow(tx, who, seq, &word))
        .unwrap();
}

fn engine(seed: u8) -> Engine {
    engine_random_keys(ROOT, [seed; 32], Arc::new(FakeClock(PLMutex::new(T0))))
}

fn all_but(n: &[Node], out: usize) -> Vec<usize> {
    (0..n.len()).filter(|i| *i != out).collect()
}

/// N's replacement, which leaves the laptop out, and the laptop's, which keeps everybody
/// but N and ranks above it.
fn two_sides(n: &[Node]) -> (Replaced, Replaced) {
    let new = n.len() - 1;
    let ours = replaces(n, new, &all_but(n, LAPTOP), LOW);
    (ours, replaces(n, LAPTOP, &all_but(n, new), HIGH))
}

/// **No device that followed the members' replacement moves to the laptop's**, however
/// that ranks and whomever it names, in accounts of two to five members.
#[test]
fn a_device_that_followed_the_members_replacement_stays() {
    for paired in 1..=4 {
        let mut n = devices(paired);
        let (ours, theirs) = two_sides(&n);
        let everybody = replaces(&n, LAPTOP, &(0..n.len()).collect::<Vec<_>>(), HIGH);
        let made_up = [engine(70), engine(71), engine(72)];
        let new = n.len() - 1;
        let padded = replaces_and(&n, LAPTOP, &all_but(&n, new), &made_up, HIGH, false);
        let members = all_but(&n, LAPTOP);
        for i in &members {
            hears(&mut n[*i], &ours);
        }
        hears(&mut n[LAPTOP], &theirs);
        let all: Vec<usize> = (0..n.len()).collect();
        talk(&mut n, &all);
        for i in members {
            for false_one in [&theirs, &everybody, &padded] {
                hears(&mut n[i], false_one);
                assert_eq!(head(&n[i]), ours.to, "member {i} of {}", paired + 1);
            }
        }
    }
}

/// **What a device does that was shown the laptop's replacement first.** It comes back
/// where more than half of the devices that one names followed the other, which takes five
/// members. In a smaller account it stays with the laptop, and is told which device to
/// look at and what to do. It takes nobody with it.
#[test]
fn a_device_that_followed_the_laptop_first_comes_back_or_is_told() {
    for paired in 1..=4_u8 {
        let mut n = devices(paired);
        let (ours, theirs) = two_sides(&n);
        let members = all_but(&n, LAPTOP);
        for i in &members {
            let first = if *i == A { &theirs } else { &ours };
            hears(&mut n[*i], first);
        }
        for i in &members {
            hears(&mut n[*i], &theirs);
            hears(&mut n[*i], &ours);
        }
        talk(&mut n, &members);
        for i in members {
            let comes_back = paired == 4;
            let want = if i == A && !comes_back {
                &theirs
            } else {
                &ours
            };
            assert_eq!(head(&n[i]), want.to, "member {i} of {}", paired + 1);
            let told = n[i].e.security_events(&n[i].db).unwrap();
            let of = |e: &&crate::alerts::SecurityEvent| e.subject == want.to;
            assert_eq!(told.iter().find(of).unwrap().kind, K::IdentityContested);
            if i == A {
                // Its own word is still the first one, wherever it is now.
                let conn = n[A].db.conn();
                let first = n[A].e.fold_anchor(conn).unwrap().0;
                let own = n[A].e.own_choices(conn, &first).unwrap();
                assert_eq!(own.of.get(&first), Some(&theirs.to));
            }
        }
    }
}

/// **A device that comes back reads the certificates it had refused**: another member was
/// renamed under the honest identity while this one followed the laptop's.
#[test]
fn a_device_that_comes_back_has_what_the_others_said_meanwhile() {
    let mut n = devices(4);
    let (ours, theirs) = two_sides(&n);
    let members = all_but(&n, LAPTOP);
    let new = n.len() - 1;
    for i in &members {
        let first = if *i == A { &theirs } else { &ours };
        hears(&mut n[*i], first);
    }
    let Node { e, db } = &mut n[new];
    e.rename_this_device(db, "Study").unwrap();
    let renamed = n[new].id();
    let name = |n: &Node| -> String {
        let sql = "SELECT nickname FROM devices WHERE device_id = ?";
        let row = n.db.conn().query_row(sql, [&renamed[..]], |r| r.get(0));
        row.unwrap()
    };
    let (from, to) = two(&mut n, new, A);
    deliver(&from.e, &from.db, &to.e, &mut to.db, false);
    assert_eq!(head(&n[A]), theirs.to);
    assert_ne!(name(&n[A]), "Study");

    hears(&mut n[A], &ours);
    talk(&mut n, &members);
    assert_eq!(head(&n[A]), ours.to);
    assert_eq!(name(&n[A]), "Study");
}

/// **A laptop that names devices it made up keeps whom it fooled**, and nobody else: no
/// number of words outvotes a roster of any size. Pairing that device again is what
/// brings it back.
#[test]
fn a_padded_roster_keeps_only_the_device_that_followed_it() {
    let mut n = devices(4);
    let (ours, _) = two_sides(&n);
    let made_up: Vec<Engine> = (70..76).map(engine).collect();
    let new = n.len() - 1;
    let padded = replaces_and(&n, LAPTOP, &all_but(&n, new), &made_up, HIGH, false);
    let members = all_but(&n, LAPTOP);
    hears(&mut n[A], &padded);
    for i in &members {
        hears(&mut n[*i], &ours);
        hears(&mut n[*i], &padded);
    }
    talk(&mut n, &members);
    // Each of the devices it made up says it followed the laptop's.
    let first = n[A].e.fold_anchor(n[A].db.conn()).unwrap().0;
    for i in members {
        for e in &made_up {
            says(&mut n[i], &e.keychain.device_id(), 1, first, padded.to);
        }
        let want = if i == A { padded.to } else { ours.to };
        assert_eq!(head(&n[i]), want, "member {i}");
    }
}

/// `n[i]` as a device that was paired under `held`, before it has the op that made it.
fn has_only_the_identity(n: &mut Node, held: &Replaced) {
    hears(n, held);
    assert_eq!(n.e.keychain.identity_id(), held.to);
    n.db.conn()
        .execute_batch("DELETE FROM identity_transitions; DELETE FROM identity_follows;")
        .unwrap();
}

/// **A device paired after the replacement starts from its sponsor's**, though it has
/// said nothing and the laptop's names it under a higher rank. While it cannot tell where
/// its identity came from it follows none.
#[test]
fn a_device_paired_after_the_replacement_starts_from_its_sponsors() {
    let mut n = devices(3);
    let (ours, theirs) = two_sides(&n);
    has_only_the_identity(&mut n[A], &ours);
    let first = n[A].e.fold_anchor(n[A].db.conn()).unwrap().0;
    hears(&mut n[A], &theirs);
    assert_eq!(head(&n[A]), first, "it cannot tell yet");
    assert_eq!(n[A].e.keychain.identity_id(), ours.to);
    hears(&mut n[A], &ours);
    assert_eq!(head(&n[A]), ours.to);
}

/// **An account that replaced its identity before the update is safe at once**: each
/// device says what it follows when its vault opens, and starts from it before that too.
#[test]
fn a_device_that_was_updated_keeps_what_it_followed() {
    let mut n = devices(3);
    let (ours, theirs) = two_sides(&n);
    let members = all_but(&n, LAPTOP);
    for i in &members {
        n[*i].is_older_build(true);
        hears(&mut n[*i], &ours);
        assert_eq!(rows(&n[*i], "identity_follows"), 0);
        n[*i].is_older_build(false);
    }
    // One has the laptop's before it has said a word.
    hears(&mut n[A], &theirs);
    let conn = n[A].db.conn();
    conn.execute("DELETE FROM identity_follows", []).unwrap();
    assert_eq!(head(&n[A]), ours.to);
    for i in &members {
        let Node { e, db } = &mut n[*i];
        db.with_tx(|tx| e.recompute_identity_head(tx)).unwrap();
        assert_eq!(rows(&n[*i], "identity_follows"), 1, "said when it opened");
    }
    talk(&mut n, &members);
    for i in members {
        hears(&mut n[i], &theirs);
        assert_eq!(head(&n[i]), ours.to);
        assert_eq!(rows(&n[i], "identity_follows"), 4);
    }
}

fn rows(n: &Node, table: &str) -> i64 {
    let sql = format!("SELECT count(*) FROM {table}");
    n.db.conn().query_row(&sql, [], |r| r.get(0)).unwrap()
}

/// **A device counts by its first word**, whichever of two arrives first.
#[test]
fn the_first_word_of_a_device_counts_in_either_order() {
    let mut n = devices(3);
    let (ours, theirs) = two_sides(&n);
    let first = n[A].e.fold_anchor(n[A].db.conn()).unwrap().0;
    let (b, sql) = (
        n[B].id(),
        "SELECT to_identity_id FROM identity_follows WHERE device_id = ?",
    );
    for order in [[(7, &ours), (9, &theirs)], [(9, &theirs), (7, &ours)]] {
        for (seq, word) in order.into_iter().chain(order) {
            says(&mut n[A], &b, seq, first, word.to);
        }
        let said: Vec<u8> = n[A]
            .db
            .conn()
            .query_row(sql, [&b[..]], |r| r.get(0))
            .unwrap();
        assert_eq!(said, ours.to);
        n[A].db
            .conn()
            .execute("DELETE FROM identity_follows", [])
            .unwrap();
    }
}

/// **A device that was removed later has no say in what came before.** N's replacement
/// names three devices that then say they followed the laptop's, which is more than half.
/// Two of them were removed since.
#[test]
fn a_device_removed_later_does_not_vote() {
    for removed_since in [false, true] {
        let mut n = devices(3);
        let (ours, theirs) = two_sides(&n);
        let new = n.len() - 1;
        hears(&mut n[new], &ours);
        if removed_since {
            let next = replaces(&n, new, &[A, new], LOW);
            hears(&mut n[new], &next);
            assert_eq!(head(&n[new]), next.to);
        }
        hears(&mut n[new], &theirs);
        let first = n[new].e.fold_anchor(n[new].db.conn()).unwrap().0;
        let ids = [n[A].id(), n[B].id(), n[R].id()];
        for id in ids {
            says(&mut n[new], &id, 1, first, theirs.to);
        }
        assert_eq!(head(&n[new]) == theirs.to, !removed_since);
    }
}

/// **A replacement sent on by a device it leaves out is its maker's still.** The laptop
/// signs N's replacement into its own log, above everything, before or after N's reaches A.
#[test]
fn a_replacement_sent_by_a_device_it_leaves_out_is_not_that_devices() {
    for laptop_first in [true, false] {
        let mut n = devices(2);
        let (ours, theirs) = two_sides(&n);
        let laptop = n[LAPTOP].id();
        let copied = Replaced {
            by: laptop,
            at: HIGH,
            ..ours.clone()
        };
        let order = if laptop_first {
            [&copied, &ours]
        } else {
            [&ours, &copied]
        };
        for op in order {
            hears(&mut n[A], op);
        }
        let by: Vec<u8> = n[A]
            .db
            .conn()
            .query_row(
                "SELECT emitter_device_id FROM identity_transitions",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(by, ours.by);
        hears(&mut n[A], &theirs);
        assert_eq!(head(&n[A]), ours.to);
    }
}

/// **A replacement cannot give a device another signing key.**
#[test]
fn a_roster_does_not_change_whose_key_a_device_signs_with() {
    let mut n = devices(2);
    let new = n.len() - 1;
    let key = |n: &Node, id: &[u8; 16]| {
        let cert = Engine::lookup_device_cert(&n.db, id).unwrap().unwrap();
        sunrise_crypto::DeviceCert::from_cbor(&cert)
            .unwrap()
            .body
            .d_s_pub
    };
    let (new_id, before) = (n[new].id(), key(&n[A], &n[new].id()));
    // The laptop's own key, under N's id.
    let (cert, to) = {
        let successor = n[LAPTOP].e.keychain.mint_successor_identity(&SystemRng);
        let laptop = &n[LAPTOP].e.keychain;
        let cert = Keychain::issue_roster_cert(
            &successor,
            new_id,
            laptop.device_signing_pub(),
            n[new].e.keychain.device_dh_pub(),
            "device",
            "test",
            T0,
        )
        .unwrap();
        (cert, successor.identity_id())
    };
    let later = std::collections::BTreeSet::new();
    let roster = [RosterEntry { cert }];
    n[A].db
        .with_tx(|tx| Engine::apply_roster(tx, &roster, &to, &later))
        .unwrap();
    assert_eq!(key(&n[A], &new_id), before);
}

/// Each of `who` hears the ops of `ops` in an order of its own, some of them twice, with
/// words between them.
fn in_any_order(n: &mut [Node], who: &[usize], ops: &[Replaced], seed: u64) {
    let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
    let mut heard: Vec<(usize, &Replaced)> = who
        .iter()
        .flat_map(|i| ops.iter().chain(ops).map(move |op| (*i, op)))
        .collect();
    heard.shuffle(&mut rng);
    for (at, (i, op)) in heard.into_iter().enumerate() {
        hears(&mut n[i], op);
        let (from, to) = (who[at % who.len()], who[(at * 7 + 3) % who.len()]);
        if from != to {
            let (from, to) = two(n, from, to);
            deliver(&from.e, &from.db, &to.e, &mut to.db, false);
        }
    }
    talk(n, who);
}

/// **Two members that replaced the identity at once end with one head on every device**,
/// in every order of delivery and with each op twice: where each keeps the other's maker,
/// and where each leaves another device out and carries the identity to the code.
#[test]
fn an_honest_race_has_one_head_in_any_order() {
    for seed in 0..24_u64 {
        let mut n = devices(3);
        let new = n.len() - 1;
        let all: Vec<usize> = (0..n.len()).collect();
        let at = |ms| (2, T0 + ms);
        let carried = seed % 2 == 1;
        let (a, b) = if carried {
            (
                replaces_and(&n, LAPTOP, &all_but(&n, B), &[], at(seed % 3), true),
                replaces_and(&n, new, &all_but(&n, B), &[], at(1), true),
            )
        } else {
            (
                replaces(&n, LAPTOP, &all, at(seed % 3)),
                replaces(&n, new, &all_but(&n, B), at(1)),
            )
        };
        let who = all_but(&n, B);
        in_any_order(&mut n, &who, &[a.clone(), b.clone()], seed);
        let heads: Vec<_> = who.iter().map(|i| head(&n[*i])).collect();
        assert!([a.to, b.to].contains(&heads[0]));
        assert!(
            heads.iter().all(|h| *h == heads[0]),
            "seed {seed}: {heads:?}"
        );
    }
}

/// **A row that says it replaced something unknown gives way to the proven one.** Whoever
/// holds the successor's secret can sign such a row and send it first.
#[test]
fn a_proven_replacement_takes_the_place_of_an_unproven_one() {
    let mut n = devices(2);
    let ours = replaces(&n, LAPTOP, &all_but(&n, n.len()), LOW);
    let blank = [0u8; 64];
    let conn = n[B].db.conn();
    conn.execute(
        "INSERT INTO identity_transitions
         (to_identity_id, from_identity_id, to_id_s_pub, to_id_d_pub, meta_epoch,
          hlc_physical_ms, hlc_logical, emitter_device_id, payload, prev_sig, next_sig,
          roster_digest, shares_digest)
         VALUES (?1, ?2, ?3, ?3, 1, 1, 0, ?2, ?3, ?4, ?4, ?3, ?3)",
        params![&ours.to[..], &[9u8; 16][..], &blank[..32], &blank[..]],
    )
    .unwrap();
    hears(&mut n[B], &ours);
    assert_eq!(head(&n[B]), ours.to);
}

/// **A roster that names only the device it fooled wins nobody else.** Both replacements
/// are sealed to the code, so nothing calls them contested, and of the devices that both
/// name, every one followed the laptop's.
#[test]
fn a_roster_that_leaves_the_others_out_does_not_win_them() {
    let mut n = devices(3);
    let new = n.len() - 1;
    let members = all_but(&n, LAPTOP);
    let ours = replaces_and(&n, new, &members, &[], LOW, true);
    let theirs = replaces_and(&n, LAPTOP, &[LAPTOP, A], &[], HIGH, true);
    hears(&mut n[A], &theirs);
    for i in &members {
        hears(&mut n[*i], &ours);
        hears(&mut n[*i], &theirs);
    }
    talk(&mut n, &members);
    for i in members {
        let want = if i == A { &theirs } else { &ours };
        assert_eq!(head(&n[i]), want.to, "member {i}");
    }
}

/// **The replacements a device knows decide with its own first word, and not their
/// order.** The laptop signs three, with words of the laptop's own.
#[test]
fn a_false_replacement_moves_nobody_in_any_order() {
    for seed in 0..12 {
        let mut n = devices(3);
        let new = n.len() - 1;
        let (ours, theirs) = two_sides(&n);
        let next = replaces(&n, LAPTOP, &all_but(&n, new), (91, T0 + 70_000));
        let everybody: Vec<usize> = (0..n.len()).collect();
        let last = replaces(&n, LAPTOP, &everybody, (92, T0 + 80_000));
        let members = all_but(&n, LAPTOP);
        for i in &members {
            hears(&mut n[*i], &ours);
        }
        in_any_order(
            &mut n,
            &everybody,
            &[theirs, next, last, ours.clone()],
            seed,
        );
        for i in members {
            assert_eq!(head(&n[i]), ours.to, "seed {seed}, member {i}");
        }
    }
}

/// **A device with nothing to go by takes the highest replacement that names it**, and
/// the highest of all where none does.
#[test]
fn a_device_with_nothing_to_go_by_follows_the_rank() {
    let n = devices(3);
    let new = n.len() - 1;
    let high = replaces(&n, new, &all_but(&n, LAPTOP), HIGH);
    let low = replaces(&n, LAPTOP, &all_but(&n, new), LOW);
    // The laptop made `low` too, so the order between those two is the old one.
    let at = (LOW.0, LOW.1 + 1);
    let named = replaces_and(&n, LAPTOP, &all_but(&n, new), &[engine(50)], at, false);
    let mut other = Node::new(engine(50));
    for op in [&low, &high] {
        hears(&mut other, op);
    }
    assert_eq!(head(&other), high.to);
    assert_eq!(
        rows(&other, "identity_follows"),
        0,
        "it holds a share of neither"
    );
    hears(&mut other, &named);
    assert_eq!(head(&other), named.to);
}

/// **A snapshot of the vault-meta stream has the replacement its writer follows before
/// any other**, so a device that comes back late starts from that one, though the laptop
/// dated its own first.
#[test]
fn a_device_that_comes_back_late_reads_the_writers_replacement_first() {
    let mut n = with_a_restored_vault();
    let laptop = n[LAPTOP].id();
    n[N].revoke(laptop);
    let ours = head(&n[N]);
    hears_up_to_the_replacement(&mut n, B, true);
    let first = head(&n[B]);
    let Node { e, db } = &mut n[LAPTOP];
    let keep_recovery_code = false;
    e.apply(db, Command::RotateIdentity { keep_recovery_code })
        .unwrap();
    let theirs = head(&n[LAPTOP]);
    let (from, to) = two(&mut n, LAPTOP, N);
    deliver(&from.e, &from.db, &to.e, &mut to.db, false);
    // Its key too, without which nobody could read the replacement yet.
    let dated = "UPDATE ops SET ts_ms = 1 WHERE device_id = ?";
    let conn = n[N].db.conn();
    assert!(conn.execute(dated, [&laptop[..]]).unwrap() > 1);
    let Node { e, db } = &mut n[N];
    let record = e.write_stream_snapshot(db, &META_STREAM).unwrap().unwrap();

    assert!(first != ours && first != theirs);
    let Node { e, db } = &mut n[B];
    let _ = e.apply_snapshot(db, &record);
    assert_eq!(rows(&n[B], "identity_transitions"), 2);
    assert_eq!(head(&n[B]), ours);
}
