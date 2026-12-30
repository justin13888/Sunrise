//! Which of several replacements of one account identity a device follows (ADR-0089).
//!
//! The laptop was removed and holds the secret of the identity that N replaced. It signs
//! a replacement of its own, and chooses everything in it: the vault-meta epoch, the
//! time and the roster.

use super::super::identity_rotation::{apply_control_at, build_transition};
use super::identity::{hears_up_to_the_replacement, restored_beside, with_a_restored_vault, N};
use super::*;
use crate::alerts::SecurityEventKind as K;
use crate::commands::CommandResult;
use crate::queries::IdentitySide;
use rand::seq::SliceRandom;
use rand::SeedableRng;

pub(super) const LAPTOP: usize = FOUNDER;
/// What orders above everything an honest device writes in these tests.
pub(super) const HIGH: (u32, u64) = (90, T0 + 60_000);
pub(super) const LOW: (u32, u64) = (2, T0 + 1);

/// A replacement of the identity, as a device hears of it.
#[derive(Clone)]
pub(super) struct Replaced {
    pub(super) op: InnerOp,
    pub(super) to: [u8; 16],
    pub(super) by: [u8; 16],
    pub(super) at: (u32, u64),
}

/// The laptop at 0, `paired` devices that it paired, and N after them.
pub(super) fn devices(paired: u8) -> Vec<Node> {
    restored_beside(paired + 1)
}

pub(super) fn replaces(n: &[Node], by: usize, keeps: &[usize], at: (u32, u64)) -> Replaced {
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

pub(super) fn hears(n: &mut Node, what: &Replaced) {
    let at = Hlc::at(what.at.1);
    apply_control_at(&n.e, &mut n.db, &what.op, &what.by, at, what.at.0);
}

pub(super) fn head(n: &Node) -> [u8; 16] {
    n.e.current_identity(n.db.conn()).unwrap().identity_id
}

/// Everything each of `who` wrote reaches the others, their words among it.
pub(super) fn talk(n: &mut [Node], who: &[usize]) {
    for _ in 0..3 {
        for (i, j) in who.iter().flat_map(|i| who.iter().map(move |j| (*i, *j))) {
            if i != j {
                let (from, to) = two(n, i, j);
                deliver(&from.e, &from.db, &to.e, &mut to.db, false);
            }
        }
    }
}

/// The person chooses `side` on this device, with all that is listed on screen.
pub(super) fn chooses(n: &mut Node, side: [u8; 16]) -> CommandResult {
    let id = |side| EntityRef::new(EntityKind::Identity, side);
    let shown = sides(n).iter().map(|s| id(s.identity_id)).collect();
    let identity = id(side);
    n.e.apply(&mut n.db, Command::FollowIdentity { identity, shown })
        .unwrap()
}

pub(super) fn sides(n: &Node) -> Vec<IdentitySide> {
    n.e.identity_sides(n.db.conn()).unwrap().0
}

/// What the person is told that hangs on several replacements.
pub(super) fn told(n: &Node) -> Vec<K> {
    let events = n.e.security_events(&n.db).unwrap();
    let of = |k: &K| {
        matches!(
            k,
            K::IdentityContested | K::IdentityRefused | K::IdentityDoubted
        )
    };
    events.into_iter().map(|e| e.kind).filter(of).collect()
}

/// Every device hears N's removal of the laptop, and nothing more.
pub(super) fn all_hear_the_removal(n: &mut [Node]) {
    let (laptop, by) = (n[LAPTOP].id(), n.len() - 1);
    let (left, right) = n.split_at_mut(by);
    for node in left.iter_mut().skip(1) {
        revoke(&node.e, &mut node.db, &right[0].e, laptop, T0 + 5);
    }
    let Node { e, db } = &mut right[0];
    revoke(&*e, db, &*e, laptop, T0 + 5);
}

fn engine(seed: u8) -> Engine {
    engine_random_keys(ROOT, [seed; 32], Arc::new(FakeClock(PLMutex::new(T0))))
}

pub(super) fn all_but(n: &[Node], out: usize) -> Vec<usize> {
    (0..n.len()).filter(|i| *i != out).collect()
}

/// N's replacement, which leaves the laptop out, and the laptop's, which keeps everybody
/// but N and ranks above it.
pub(super) fn two_sides(n: &[Node]) -> (Replaced, Replaced) {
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

/// **A device that was shown the laptop's replacement first stays with it until the
/// person chooses**, and the person is asked on every device that has both, in accounts of
/// two to five members. Who made each and whom it keeps is what they are shown.
#[test]
fn a_device_that_followed_the_laptop_stays_until_the_person_chooses() {
    for paired in 1..=4_u8 {
        let mut n = devices(paired);
        let (ours, theirs) = two_sides(&n);
        let members = all_but(&n, LAPTOP);
        let first = |i: usize| if i == A { &theirs } else { &ours };
        for i in &members {
            hears(&mut n[*i], first(*i));
            assert_eq!((sides(&n[*i]).len(), told(&n[*i])), (0, vec![]));
            for op in [&theirs, &ours, &theirs] {
                hears(&mut n[*i], op);
            }
        }
        talk(&mut n, &members);
        for i in &members {
            assert_eq!(head(&n[*i]), first(*i).to, "member {i} of {}", paired + 1);
            assert_eq!(told(&n[*i]), [K::IdentityContested]);
            let shown = sides(&n[*i]);
            assert_eq!(shown.len(), 2);
            for side in &shown {
                let by = if side.identity_id == ours.to {
                    &ours
                } else {
                    &theirs
                };
                assert_eq!((side.maker, side.identity_id), (by.by, by.to));
                assert_eq!(side.made_at_ms, by.at.1);
                assert_eq!(
                    side.devices.len() + side.unknown_devices,
                    usize::from(paired) + 1
                );
                let left_out = if by.by == ours.by {
                    LAPTOP
                } else {
                    n.len() - 1
                };
                assert_eq!(side.names_this_device, *i != left_out);
            }
            assert!(shown[0].followed && !shown[1].followed);
        }
        assert!(chooses(&mut n[A], ours.to).recovery_code_retired);
        assert_eq!(head(&n[A]), ours.to);
        assert_eq!(n[A].e.keychain.identity_id(), ours.to, "it has its share");
        assert!(sides(&n[A]).iter().all(|s| s.answered) && told(&n[A]).is_empty());
        hears(&mut n[A], &theirs);
        assert_eq!(head(&n[A]), ours.to);
    }
}

/// **Who keeps what they have is not asked again**, until another replacement comes.
#[test]
fn a_choice_to_stay_is_kept() {
    let mut n = devices(3);
    let (ours, theirs) = two_sides(&n);
    let next = replaces(&n, LAPTOP, &[LAPTOP, A], (91, T0 + 70_000));
    for op in [&ours, &theirs] {
        hears(&mut n[A], op);
    }
    assert!(!chooses(&mut n[A], ours.to).recovery_code_retired);
    assert_eq!((head(&n[A]), told(&n[A])), (ours.to, vec![]));
    hears(&mut n[A], &next);
    let shown: Vec<_> = sides(&n[A])
        .iter()
        .map(|s| (s.identity_id, s.answered))
        .collect();
    assert_eq!(
        shown,
        [(ours.to, true), (next.to, false), (theirs.to, true)]
    );
    assert_eq!(told(&n[A]), [K::IdentityContested]);
    assert_eq!(head(&n[A]), ours.to);
}

/// **A device that the chosen replacement does not name has to be paired again**: it
/// follows that one and speaks for the account no longer. What no replacement leads to
/// cannot be chosen.
#[test]
fn a_choice_that_leaves_this_device_out_says_so() {
    let mut n = devices(2);
    let new = n.len() - 1;
    let (ours, theirs) = two_sides(&n);
    for op in [&ours, &theirs] {
        hears(&mut n[new], op);
    }
    assert!(!sides(&n[new])[1].names_this_device);
    chooses(&mut n[new], theirs.to);
    assert_eq!(head(&n[new]), theirs.to);
    assert_eq!(n[new].e.keychain.identity_id(), ours.to);

    let identity = EntityRef::new(EntityKind::Identity, [7; 16]);
    let Node { e, db } = &mut n[new];
    let refused = e.apply(
        db,
        Command::FollowIdentity {
            identity,
            shown: vec![],
        },
    );
    assert!(matches!(refused, Err(EngineError::NotFound(_))));
    assert_eq!(head(&n[new]), theirs.to);
}

/// **A device that heard of the removal takes no replacement of the laptop's**, whatever
/// it ranks and names. It waits, says so, and takes the members' when that arrives.
#[test]
fn a_device_that_heard_of_the_removal_waits_for_the_members_replacement() {
    let mut n = devices(3);
    let (ours, theirs) = two_sides(&n);
    let everybody = replaces(&n, LAPTOP, &(0..n.len()).collect::<Vec<_>>(), HIGH);
    all_hear_the_removal(&mut n);
    for i in all_but(&n, LAPTOP) {
        let first = head(&n[i]);
        for op in [&theirs, &everybody] {
            hears(&mut n[i], op);
        }
        assert_eq!(head(&n[i]), first);
        assert_eq!(told(&n[i]), [K::IdentityRefused; 2]);
        assert!(sides(&n[i]).iter().all(|s| s.maker_removed && !s.followed));
        hears(&mut n[i], &ours);
        assert_eq!(head(&n[i]), ours.to);
        assert_eq!(told(&n[i]), [K::IdentityContested; 2]);
    }
}

/// The same where the laptop's arrived first and could not be judged: it replaces an
/// identity this device had not heard of. The removal came between.
#[test]
fn a_replacement_that_arrived_early_is_judged_when_it_would_be_taken() {
    for removal_heard in [false, true] {
        let mut n = devices(2);
        let new = n.len() - 1;
        let ours = replaces(&n, new, &(0..=new).collect::<Vec<_>>(), LOW);
        hears(&mut n[LAPTOP], &ours);
        hears(&mut n[new], &ours);
        // The laptop's, of the identity that N made.
        let ids = n[LAPTOP].e.keychain.identity_id();
        assert_eq!(ids, ours.to);
        let Some(theirs) = replaces_the_next(&mut n, new, &ours) else {
            panic!("N holds the secret of what it made")
        };
        let theirs = Replaced {
            by: n[LAPTOP].id(),
            ..theirs
        };
        hears(&mut n[A], &theirs);
        if removal_heard {
            all_hear_the_removal(&mut n);
        }
        hears(&mut n[A], &ours);
        let want = if removal_heard { ours.to } else { theirs.to };
        assert_eq!(head(&n[A]), want);
    }
}

/// **Of several that arrived early the first to arrive is taken**, though the laptop's
/// ranks above it.
#[test]
fn the_first_of_several_that_arrived_early_is_taken() {
    let mut n = devices(2);
    let new = n.len() - 1;
    let ours = replaces(&n, new, &(0..=new).collect::<Vec<_>>(), LOW);
    hears(&mut n[new], &ours);
    let next = |n: &mut Vec<Node>, by: usize, at| Replaced {
        by: n[by].id(),
        at,
        ..replaces_the_next(n, new, &ours).expect("N holds the secret of what it made")
    };
    let first = next(&mut n, new, LOW);
    let theirs = next(&mut n, LAPTOP, HIGH);
    for op in [&first, &theirs, &ours] {
        hears(&mut n[A], op);
    }
    assert_eq!(head(&n[A]), first.to);
}

/// `by` replaces the identity it has now, keeping A, the laptop and itself.
fn replaces_the_next(n: &mut [Node], by: usize, now: &Replaced) -> Option<Replaced> {
    if !n[by].e.keychain.can_rotate_identity() || head(&n[by]) != now.to {
        return None;
    }
    let next = replaces(n, by, &[LAPTOP, A, by], HIGH);
    Some(next)
}

/// **Any number of replacements is shown a few at a time, the first of each maker before
/// others**, so the laptop's do not hide another device's.
#[test]
fn many_replacements_do_not_hide_another_devices() {
    let mut n = devices(2);
    let new = n.len() - 1;
    for _ in 0..21 {
        let more = replaces(&n, LAPTOP, &[LAPTOP, A], HIGH);
        hears(&mut n[A], &more);
    }
    let ours = replaces(&n, new, &all_but(&n, LAPTOP), LOW);
    hears(&mut n[A], &ours);
    let shown = sides(&n[A]);
    assert_eq!(shown.len(), 9);
    assert_eq!(shown[2].identity_id, ours.to);
    let known = n[A].e.known_identities(n[A].db.conn()).unwrap().ids;
    assert!(known.contains(&ours.to));
}

/// **A device that is brought back reads the certificates it had refused**: another member was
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
    chooses(&mut n[A], ours.to);
    assert_eq!(head(&n[A]), ours.to);
    assert_eq!(name(&n[A]), "Study");
}

/// `n[i]` as a device that was paired under `held`, before it has the op that made it.
fn has_only_the_identity(n: &mut Node, held: &Replaced) {
    hears(n, held);
    assert_eq!(n.e.keychain.identity_id(), held.to);
    n.db.conn()
        .execute_batch("DELETE FROM identity_transitions; DELETE FROM identity_choices;")
        .unwrap();
}

/// **A device paired after the replacement starts from its sponsor's**, though it has
/// stored no choice and the laptop's names it under a higher rank. While it cannot tell where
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

/// The vault as migration 0071 finds it: no choice and no order of arrival.
fn as_before_the_update(n: &Node) {
    n.db.conn()
        .execute_batch("DELETE FROM identity_choices; UPDATE identity_transitions SET arrived = 0;")
        .unwrap();
}

/// **An account that replaced its identity before the update is safe at once**: each
/// device stores what it follows when its vault opens, and follows it before that too.
#[test]
fn a_device_that_was_updated_keeps_what_it_followed() {
    let mut n = devices(3);
    let (ours, theirs) = two_sides(&n);
    for i in all_but(&n, LAPTOP) {
        hears(&mut n[i], &ours);
        hears(&mut n[i], &theirs);
        as_before_the_update(&n[i]);
        assert_eq!(head(&n[i]), ours.to);
        let Node { e, db } = &mut n[i];
        db.with_tx(|tx| e.recompute_identity_head(tx)).unwrap();
        assert_eq!(rows(&n[i], "identity_choices"), 1);
        assert_eq!(head(&n[i]), ours.to);
        assert_eq!(told(&n[i]), [K::IdentityContested]);
    }
}

/// **A vault from before that holds a share of none takes the highest**, as it did.
#[test]
fn a_vault_from_before_that_holds_no_share_keeps_the_old_order() {
    let n = devices(3);
    let new = n.len() - 1;
    let low = replaces(&n, LAPTOP, &all_but(&n, new), LOW);
    let high = replaces(&n, new, &all_but(&n, LAPTOP), HIGH);
    let mut other = Node::new(engine(50));
    for op in [&low, &high] {
        hears(&mut other, op);
    }
    assert_eq!(head(&other), low.to, "the first that arrives");
    as_before_the_update(&other);
    let Node { e, db } = &mut other;
    db.with_tx(|tx| e.recompute_identity_head(tx)).unwrap();
    assert_eq!(head(&other), high.to);
}

fn rows(n: &Node, table: &str) -> i64 {
    let sql = format!("SELECT count(*) FROM {table}");
    n.db.conn().query_row(&sql, [], |r| r.get(0)).unwrap()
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

/// The same after the removal was heard: the copy the laptop sent is not taken, and the
/// maker's own is.
#[test]
fn a_replacement_the_laptop_sent_on_is_taken_when_its_maker_sends_it() {
    let mut n = devices(2);
    let (ours, _) = two_sides(&n);
    let first = head(&n[A]);
    all_hear_the_removal(&mut n);
    let copied = Replaced {
        by: n[LAPTOP].id(),
        ..ours.clone()
    };
    hears(&mut n[A], &copied);
    assert_eq!(head(&n[A]), first);
    hears(&mut n[A], &ours);
    assert_eq!(head(&n[A]), ours.to);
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
/// what they write between them.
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

/// **Two members that replaced the identity at once leave the devices on two sides until
/// the person chooses**, in every order of delivery and with each op twice. Each device
/// has the first it heard, each asks, and one choice on every device brings all together.
#[test]
fn an_honest_race_ends_with_the_persons_choice() {
    for seed in 0..24_u64 {
        let mut n = devices(3 + (seed % 3) as u8);
        let new = n.len() - 1;
        let carry = seed % 2 == 1;
        let everybody: Vec<usize> = (0..n.len()).collect();
        let at = |ms| (2, T0 + ms);
        let a = replaces_and(&n, LAPTOP, &everybody, &[], at(seed % 3), carry);
        let b = replaces_and(&n, new, &everybody, &[], at(1), carry);
        in_any_order(&mut n, &everybody, &[a.clone(), b.clone()], seed);
        for i in &everybody {
            assert!([a.to, b.to].contains(&head(&n[*i])));
            assert_eq!(told(&n[*i]), [K::IdentityContested], "seed {seed}, {i}");
            chooses(&mut n[*i], b.to);
        }
        talk(&mut n, &everybody);
        for i in everybody {
            assert_eq!(head(&n[i]), b.to, "seed {seed}, {i}");
            assert_eq!(n[i].e.keychain.identity_id(), b.to);
            assert!(told(&n[i]).is_empty());
        }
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

/// **No number of the laptop's moves a member, in any order.** It signs three.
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

/// **A snapshot of the vault-meta stream has the replacement its writer follows before
/// any other**, so a device that comes back late starts from that one, though the laptop
/// dated its own first. So it does where the laptop was not removed and both are honest.
#[test]
fn a_device_that_comes_back_late_reads_the_writers_replacement_first() {
    for removed in [true, false] {
        let mut n = with_a_restored_vault();
        let laptop = n[LAPTOP].id();
        let rotate = Command::RotateIdentity {
            keep_recovery_code: false,
        };
        if removed {
            n[N].revoke(laptop);
        } else {
            let Node { e, db } = &mut n[N];
            e.apply(db, rotate.clone()).unwrap();
        }
        let ours = head(&n[N]);
        hears_up_to_the_replacement(&mut n, B, true);
        let first = head(&n[B]);
        let Node { e, db } = &mut n[LAPTOP];
        e.apply(db, rotate).unwrap();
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
        assert_eq!(rows(&n[B], "identity_transitions"), 2, "removed: {removed}");
        assert_eq!(head(&n[B]), ours, "removed: {removed}");
    }
}
