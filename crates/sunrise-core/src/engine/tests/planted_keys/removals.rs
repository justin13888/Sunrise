//! Who made a removal that does not count here, and when the person is asked about one
//! again after they chose (ADR-0089, #1652).

use super::choice::{counts_as_removed, described, event, made_up, removed_by, side, MadeUp};
use super::contest::{all_but, chooses, devices, head, hears, replaces, told, HIGH, LAPTOP, LOW};
use super::*;
use crate::alerts::{RemovedBy, SecurityEventKind as K};
use crate::engine::identity_contest::MAX_ASKED;

/// A phone beside B, which A knows as well.
const C: usize = 3;

/// What A goes with, and what it does not.
struct Answered {
    n: Vec<Node>,
    /// A restored vault, whose list A goes with. N and the laptop are not on it.
    vault: MadeUp,
    /// The replacement by that vault, by N and by the laptop.
    sides: [[u8; 16]; 3],
}

impl Answered {
    /// The person has answered all three. N's list has `ours`, and the laptop's everybody.
    fn with(ours: impl Fn(&[Node]) -> Vec<usize>) -> Self {
        let mut n = devices(3);
        let new = n.len() - 1;
        let vault = made_up(&mut n, 70, "Restored");
        let followed = vault.replaces_with(&[&n[A], &n[B], &n[C]]);
        vault.is_heard(&mut n[A], &followed);
        let ours = replaces(&n, new, &ours(&n), LOW);
        let theirs = replaces(&n, LAPTOP, &(0..n.len()).collect::<Vec<_>>(), HIGH);
        hears(&mut n[A], &ours);
        hears(&mut n[A], &theirs);
        let mut this = Self {
            n,
            vault,
            sides: [followed.to, ours.to, theirs.to],
        };
        this.answers();
        assert_eq!(head(&this.n[A]), followed.to);
        this
    }

    /// Everybody is on N's list, the laptop too.
    fn with_everybody() -> Self {
        Self::with(|n| (0..n.len()).collect())
    }

    /// The person stays with what A goes with.
    fn answers(&mut self) {
        chooses(&mut self.n[A], self.sides[0]);
        assert_eq!(told(&self.n[A]), vec![]);
    }

    fn is_asked(&self) -> bool {
        !told(&self.n[A]).is_empty()
    }

    /// A hears that `by` removed `device`.
    fn removes(&mut self, by: usize, device: [u8; 16], at: u64) {
        let (from, to) = two(&mut self.n, by, A);
        revoke(&to.e, &mut to.db, &from.e, device, T0 + at);
    }

    /// What A lists as removed by N's list.
    fn removals(&self) -> Vec<RemovedBy> {
        side(&self.n[A], self.sides[1]).removals
    }
}

/// **A list that a removed device made up, and that names N, does not pass for N's.** N
/// removed the phone. On its own list it is the device that made it, and on the other one a
/// device that is on it.
#[test]
fn a_made_up_list_that_names_an_honest_device_reads_differently() {
    let mut a = Answered::with_everybody();
    let new = a.n.len() - 1;
    let false_one = made_up(&mut a.n, 71, "Mac");
    let theirs = false_one.replaces(&a.n);
    false_one.is_heard(&mut a.n[A], &theirs);
    let (honest, phone) = (a.n[new].id(), a.n[B].id());
    a.removes(new, phone, 5);
    assert!(!counts_as_removed(&a.n[A], phone));

    let at = &a.n[A];
    assert_eq!(a.removals(), [removed_by(at, honest, true, &[phone])]);
    let seen = side(at, theirs.to);
    assert_eq!(seen.removals, [removed_by(at, honest, false, &[phone])]);
    let by_name = |r: &RemovedBy| r.by.contains(&crate::bytes::hex_bytes(&honest)[..16]);
    assert!(seen.removals.iter().all(by_name), "with its id");
}

/// **A removed laptop's removal does not use up the question about a real one**, not even
/// where it names the same phone first.
#[test]
fn a_real_removal_is_asked_about_after_the_laptops() {
    let mut a = Answered::with_everybody();
    let new = a.n.len() - 1;
    let (laptop, honest) = (a.n[LAPTOP].id(), a.n[new].id());
    let (phone, other) = (a.n[B].id(), a.n[C].id());
    a.removes(LAPTOP, phone, 5);
    assert!(a.is_asked());
    a.answers();

    a.removes(new, phone, 6);
    assert!(a.is_asked(), "it is N that says so now");
    let first = a.removals().swap_remove(0);
    assert_eq!(first, removed_by(&a.n[A], honest, true, &[phone]));
    assert_eq!(event(&a.n[A], K::IdentityContested).removals_answered, 1);
    a.answers();

    a.removes(new, other, 7);
    assert!(a.is_asked(), "and of another phone");
    assert_eq!(event(&a.n[A], K::IdentityContested).removals_answered, 2);
    a.answers();
    let at = &a.n[A];
    assert_eq!(
        a.removals(),
        [
            removed_by(at, honest, true, &[phone, other]),
            removed_by(at, laptop, false, &[phone])
        ],
        "all of it stays listed"
    );
}

/// The same removal over again is no news. The record of it is replaced each time.
#[test]
fn the_same_removal_is_not_asked_about_twice() {
    let mut a = Answered::with_everybody();
    let phone = a.n[B].id();
    for at in 5..9 {
        a.removes(LAPTOP, phone, at);
        assert_eq!(a.is_asked(), at == 5);
        if at == 5 {
            a.answers();
        }
    }
}

/// **A device can ask for the person only so often, and only for itself.** The laptop makes
/// up device after device and removes each. After that a real removal is asked about.
#[test]
fn the_limit_on_new_questions_is_each_devices_own() {
    let mut a = Answered::with_everybody();
    let new = a.n.len() - 1;
    let mut asked = 0;
    for i in 0..20 {
        a.removes(LAPTOP, [100 + i; 16], 5 + u64::from(i));
        if a.is_asked() {
            asked += 1;
            a.answers();
        }
    }
    assert_eq!(asked, MAX_ASKED);
    let (honest, phone) = (a.n[new].id(), a.n[B].id());
    a.removes(new, phone, 60);
    assert!(a.is_asked());
    let first = a.removals().swap_remove(0);
    assert_eq!(first, removed_by(&a.n[A], honest, true, &[phone]));
}

/// **Many removals at once do not push a real one off the list**, and what was not on the
/// screen does not count as shown.
#[test]
fn many_removals_do_not_hide_a_real_one() {
    let mut a = Answered::with_everybody();
    let new = a.n.len() - 1;
    for i in 0..20 {
        a.removes(LAPTOP, [100 + i; 16], 5 + u64::from(i));
    }
    let (honest, phone) = (a.n[new].id(), a.n[B].id());
    a.removes(new, phone, 60);
    let shown = a.removals();
    assert_eq!(shown[0], removed_by(&a.n[A], honest, true, &[phone]));
    assert_eq!(shown[1].devices.len(), 7);
    assert_eq!(side(&a.n[A], a.sides[1]).removals_not_shown, 13);
    let on_the_laptops = side(&a.n[A], a.sides[2]).removals;
    let by_n = removed_by(&a.n[A], honest, false, &[phone]);
    assert_eq!(on_the_laptops[1], by_n, "nor off its own");
    chooses(&mut a.n[A], a.sides[0]);
    assert!(a.is_asked(), "of the laptop's there was room for seven");
    a.answers();
}

/// What the question is about is on the screen, before what was shown.
#[test]
fn what_was_not_shown_yet_is_listed_first() {
    let mut a = Answered::with_everybody();
    let new = a.n.len() - 1;
    for i in 0..4 {
        a.removes(new, [100 + i; 16], 5 + u64::from(i));
        a.removes(LAPTOP, [110 + i; 16], 5 + u64::from(i));
    }
    a.answers();
    for i in 4..6 {
        a.removes(LAPTOP, [110 + i; 16], 5 + u64::from(i));
    }
    a.answers();
    let late = [120; 16];
    a.removes(LAPTOP, late, 60);
    assert!(a.is_asked());
    let first = a.removals().swap_remove(0);
    assert_eq!(
        first.devices[0],
        removed_by(&a.n[A], late, false, &[late]).by
    );
}

/// **A list whose maker counts as removed here is asked about once more, and no oftener.**
/// The maker can be the removed laptop. On a device that goes with a removed device's list it
/// can be N, which that list removed, and the question says who did it.
#[test]
fn a_list_by_a_removed_device_is_asked_about_once_more() {
    for (by_n, removed) in [(true, true), (true, false), (false, true), (false, false)] {
        let mut a = Answered::with(|n| all_but(n, LAPTOP));
        let new = a.n.len() - 1;
        let (maker, list) = if by_n {
            (new, a.sides[1])
        } else {
            (LAPTOP, a.sides[2])
        };
        let (maker_id, vault) = (a.n[maker].id(), a.vault.node.id());
        if removed {
            let Node { e, db } = &mut a.n[A];
            revoke(e, db, &a.vault.node.e, maker_id, T0 + 4);
        }
        assert_eq!(counts_as_removed(&a.n[A], maker_id), removed);
        // N is on the laptop's list too, which asks for itself.
        let asked = |a: &Answered| !side(&a.n[A], list).answered;
        assert!(!asked(&a), "the removal alone is no question");

        let phones = [a.n[B].id(), a.n[C].id()];
        a.removes(maker, phones[0], 5);
        assert!(asked(&a), "by N: {by_n}, removed: {removed}");
        let events = a.n[A].e.security_events(&a.n[A].db).unwrap();
        let told = events.into_iter().find(|e| e.subject == list);
        let removal = told.expect("it is told").removal;
        let by = removed.then(|| described(&a.n[A], vault));
        assert_eq!(removal.and_then(|r| r.by), by);
        a.answers();
        // Once more, with nothing new: that does not start it over.
        a.answers();

        a.removes(maker, phones[1], 6);
        assert_eq!(asked(&a), !removed);
        a.answers();
        a.removes(maker, [120; 16], 7);
        assert_eq!(asked(&a), !removed, "and not after another answer");
        let listed = side(&a.n[A], list).removals;
        assert_eq!(
            listed[0].devices.len() + listed.get(1).map_or(0, |r| r.devices.len()),
            3
        );
    }
}

/// **The mark of a list is of what is known of it, and not of names.** A device writes its
/// own, so a removed one could change it without end.
#[test]
fn a_mark_is_of_facts_and_not_of_names() {
    let mut a = Answered::with_everybody();
    let new = a.n.len() - 1;
    let [_, ours, theirs] = a.sides;
    let marks = |a: &Answered| [ours, theirs].map(|to| side(&a.n[A], to).mark);
    let was = marks(&a);
    assert_ne!(was[0], was[1]);

    let sql = "UPDATE devices SET nickname = 'Mac' WHERE device_id = ?1";
    let (laptop, honest) = (a.n[LAPTOP].id(), a.n[new].id());
    for renamed in [laptop, honest] {
        let named = a.n[A].db.conn().execute(sql, [&renamed[..]]).unwrap();
        assert_eq!(named, 1);
    }
    assert_eq!(side(&a.n[A], theirs).maker_name.as_deref(), Some("Mac"));
    assert_eq!(marks(&a), was);

    // A removal by its list, one by another device, one of its maker, and of that remover.
    let (phone, other, vault) = (a.n[B].id(), a.n[C].id(), a.vault.node.id());
    let mut seen = vec![was[1].clone()];
    let mut is_new = |a: &Answered, what: &str| {
        let mark = marks(a)[1].clone();
        assert!(!seen.contains(&mark), "{what}");
        seen.push(mark);
    };
    a.removes(LAPTOP, phone, 5);
    is_new(&a, "a removal");
    a.removes(new, phone, 6);
    is_new(&a, "the same by another device");
    let Node { e, db } = &mut a.n[A];
    revoke(e, db, &a.vault.node.e, laptop, T0 + 7);
    is_new(&a, "its maker is removed");
    a.removes(B, vault, 8);
    a.removes(C, other, 9);
    is_new(&a, "and more");
}

/// The same removal by another device is another fact.
#[test]
fn a_mark_is_of_who_removed_a_device() {
    let mut a = Answered::with_everybody();
    let (laptop, honest, theirs) = (a.n[LAPTOP].id(), a.n[a.n.len() - 1].id(), a.sides[2]);
    let phone = a.n[B].id();
    a.removes(LAPTOP, phone, 5);
    let was = side(&a.n[A], theirs);
    let sql = "UPDATE device_revoke_ops SET sender = ?1 WHERE sender = ?2";
    let conn = a.n[A].db.conn();
    assert_eq!(conn.execute(sql, [&honest[..], &laptop[..]]).unwrap(), 1);
    let now = side(&a.n[A], theirs);
    assert_eq!(now.removals, [removed_by(&a.n[A], honest, false, &[phone])]);
    assert_ne!(now.mark, was.mark);
}

/// **What changed after the person was asked does not count as shown**, also where they
/// chose that very list. They chose N's, and heard only afterwards that N was removed.
#[test]
fn what_is_new_about_the_chosen_list_is_still_told() {
    for shown in [true, false] {
        let mut a = Answered::with_everybody();
        let new = a.n.len() - 1;
        let honest = a.n[new].id();
        let Node { e, db } = &mut a.n[A];
        revoke(e, db, &a.vault.node.e, honest, T0 + 5);
        a.removes(new, a.n[B].id(), 6);

        let ours = a.sides[1];
        let id = |side| EntityRef::new(EntityKind::Identity, side);
        let sides = a.sides.iter().filter(|side| shown || **side != ours);
        let choice = Command::FollowIdentity {
            identity: id(ours),
            shown: sides.map(|side| id(*side)).collect(),
        };
        let Node { e, db } = &mut a.n[A];
        e.apply(db, choice).unwrap();
        assert_eq!(head(&a.n[A]), ours);
        assert_eq!(side(&a.n[A], ours).answered, shown);
        let listed = "SELECT count(*) FROM identity_removals_shown WHERE to_identity_id = ?1";
        let count: i64 = a.n[A]
            .db
            .conn()
            .query_row(listed, [&ours[..]], |r| r.get(0))
            .unwrap();
        assert_eq!(count, i64::from(shown));
    }
}
