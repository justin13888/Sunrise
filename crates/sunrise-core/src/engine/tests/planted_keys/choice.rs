//! What the person is shown of several replacements of the account identity, and what a
//! choice does (ADR-0089). Nothing but that choice moves a device, so a removed device
//! that cannot move one tries to be chosen.

use super::contest::{
    all_but, all_hear_the_removal, chooses, devices, head, hears, replaces, sides, talk, told,
    two_sides, Replaced, HIGH, LAPTOP, LOW,
};
use super::identity::holds_the_laptops_identity;
use super::*;
use crate::alerts::{Removal, RemovedBy, SecurityEvent, SecurityEventKind as K};
use crate::queries::IdentitySide;

/// A device that the laptop makes up under `name`, certified with the secret it holds.
pub(super) struct MadeUp {
    pub(super) node: Node,
    cert: InnerOp,
}

pub(super) fn made_up(n: &mut [Node], seed: u8, name: &str) -> MadeUp {
    let node = holds_the_laptops_identity(n, seed);
    let keys = &node.e.keychain;
    let cert = n[LAPTOP]
        .e
        .keychain
        .issue_cert_for(
            node.id(),
            keys.device_signing_pub(),
            keys.device_dh_pub(),
            name,
            "macos",
            T0,
        )
        .unwrap();
    let cert = InnerOp::DeviceCertPublish(cert);
    MadeUp { node, cert }
}

impl MadeUp {
    /// It replaces the first identity and keeps everybody.
    pub(super) fn replaces(&self, n: &[Node]) -> Replaced {
        self.replaces_with(&n.iter().collect::<Vec<_>>())
    }

    /// It replaces the first identity and keeps `keeps`.
    pub(super) fn replaces_with(&self, keeps: &[&Node]) -> Replaced {
        let keeps = keeps.iter().map(|n| &n.e);
        let roster: Vec<&Engine> = keeps.chain([&self.node.e]).collect();
        let (op, to) =
            super::super::identity_rotation::build_transition(&self.node.e, &roster, false, T0);
        Replaced {
            op,
            to,
            by: self.node.id(),
            at: HIGH,
        }
    }

    /// `n` hears of the device, and then of `what` it made.
    pub(super) fn is_heard(&self, n: &mut Node, what: &Replaced) {
        super::super::identity_rotation::apply_control_at(
            &n.e,
            &mut n.db,
            &self.cert,
            &self.node.id(),
            Hlc::at(T0 + 9),
            1,
        );
        hears(n, what);
    }
}

fn name_of(n: &Node, device: [u8; 16]) -> String {
    let sql = "SELECT nickname FROM devices WHERE device_id = ?1";
    let row = n.db.conn().query_row(sql, [&device[..]], |r| r.get(0));
    row.unwrap()
}

pub(super) fn side(n: &Node, to: [u8; 16]) -> IdentitySide {
    let mut sides = sides(n);
    sides.retain(|s| s.identity_id == to);
    sides.pop().expect("it is listed")
}

/// What the person is told of `kind`.
pub(super) fn event(n: &Node, kind: K) -> SecurityEvent {
    let mut events = n.e.security_events(&n.db).unwrap();
    events.retain(|e| e.kind == kind);
    events.pop().expect("it is told")
}

/// `device` as a person on `n` reads it.
pub(super) fn described(n: &Node, device: [u8; 16]) -> String {
    n.e.described(n.db.conn(), &device).unwrap()
}

/// What `n` says of `by` having removed `devices`.
pub(super) fn removed_by(
    n: &Node,
    by: [u8; 16],
    by_maker: bool,
    devices: &[[u8; 16]],
) -> RemovedBy {
    RemovedBy {
        by: described(n, by),
        by_maker,
        devices: devices.iter().map(|d| described(n, *d)).collect(),
    }
}

pub(super) fn counts_as_removed(n: &Node, device: [u8; 16]) -> bool {
    n.e.is_known_to_be_removed(n.db.conn(), &device).unwrap()
}

/// How many replacements are not listed.
fn hidden(n: &Node) -> usize {
    n.e.identity_sides(n.db.conn()).unwrap().1
}

/// Whether both ask for the same, so that neither is offered as the safe one.
fn are_put_alike(one: &IdentitySide, other: &IdentitySide) -> bool {
    one.needs_care() && other.needs_care()
}

/// **A made-up device under an honest one's name is told apart from it** (D9) by its id and
/// by when this device first heard of it. Its name is what it says.
#[test]
fn a_made_up_maker_under_a_members_name_is_told_apart() {
    for removal_heard in [false, true] {
        let mut n = devices(2);
        let (ours, _) = two_sides(&n);
        if removal_heard {
            all_hear_the_removal(&mut n);
        }
        hears(&mut n[A], &ours);
        let named = name_of(&n[A], ours.by);
        let false_one = made_up(&mut n, 70, &named);
        let theirs = false_one.replaces(&n);
        false_one.is_heard(&mut n[A], &theirs);
        assert_eq!(head(&n[A]), ours.to);

        let (honest, seen) = (side(&n[A], ours.to), side(&n[A], theirs.to));
        assert_eq!(seen.maker_name, honest.maker_name, "it names itself");
        assert!(!seen.maker_removed && seen.names_this_device);
        assert_ne!(seen.maker_short_id, honest.maker_short_id);
        assert!(are_put_alike(&honest, &seen));
        assert!(!honest.maker_new_after_removal);
        assert_eq!(seen.maker_new_after_removal, removal_heard);
        let by = n[A].e.security_events(&n[A].db).unwrap();
        let by = by.into_iter().find(|e| e.kind == K::IdentityContested);
        let said = by.and_then(|e| e.by).unwrap();
        assert_eq!(said, format!("{named} ({})", seen.maker_short_id));
    }
}

/// **On a device that was fooled the false side is not the safe one** (D9). Before A hears
/// of the removal, a device that the laptop made up under N's name replaces the identity
/// and leaves N out. A follows it, so the list that A goes by is the removed device's, and
/// N is not on it. Then the removal and N's replacement come.
#[test]
fn a_false_list_does_not_vouch_for_its_maker_or_against_the_honest_one() {
    let mut n = devices(2);
    let new = n.len() - 1;
    let (ours, _) = two_sides(&n);
    let named = name_of(&n[A], ours.by);
    let false_one = made_up(&mut n, 70, &named);
    let keeps: Vec<&Engine> = n[..new]
        .iter()
        .map(|n| &n.e)
        .chain([&false_one.node.e])
        .collect();
    let (op, to) =
        super::super::identity_rotation::build_transition(&false_one.node.e, &keeps, false, T0);
    let theirs = Replaced {
        op,
        to,
        by: false_one.node.id(),
        at: HIGH,
    };
    false_one.is_heard(&mut n[A], &theirs);
    assert_eq!(head(&n[A]), theirs.to, "A is fooled");
    // The two were heard of at different times, which is all there is to tell them by.
    let (seen_at, known_since) = (T0 + 9, T0 - 1_000_000);
    let heard = "UPDATE devices SET first_heard_ms = ?2 WHERE device_id = ?1";
    for (device, at) in [(theirs.by, seen_at), (ours.by, known_since)] {
        let db = n[A].db.conn();
        db.execute(heard, rusqlite::params![&device[..], at])
            .unwrap();
    }
    all_hear_the_removal(&mut n);
    let laptop = n[LAPTOP].id();
    assert!(!counts_as_removed(&n[A], laptop), "N is not on that list");
    hears(&mut n[A], &ours);

    let (honest, seen) = (side(&n[A], ours.to), side(&n[A], theirs.to));
    assert!(seen.followed && !honest.followed);
    let by_n = removed_by(&n[A], ours.by, true, &[laptop]);
    assert_eq!(honest.removals, vec![by_n.clone()], "and is told of it");
    assert!(seen.removals.is_empty());
    assert_eq!(event(&n[A], K::IdentityContested).removed, [by_n]);
    assert!(are_put_alike(&honest, &seen), "to keep it too");
    for side in [&honest, &seen] {
        assert!(!side.maker_removed && !side.maker_new_after_removal);
    }
    assert_eq!(
        (honest.maker_first_heard_ms, seen.maker_first_heard_ms),
        (Some(known_since), Some(seen_at))
    );
    let kept = |id: [u8; 16]| n[A].e.described(n[A].db.conn(), &id).unwrap();
    assert!(seen.devices.contains(&kept(theirs.by)), "with its id");
    assert!(!seen.devices.contains(&kept(ours.by)));
    chooses(&mut n[A], ours.to);
    assert_eq!(head(&n[A]), ours.to);
    assert_eq!(n[A].e.keychain.identity_id(), ours.to);
    assert!(
        counts_as_removed(&n[A], laptop),
        "it counts after the choice"
    );
}

/// **A stolen phone that the other side removed is told of** (D15). After an honest race A
/// follows the laptop's list, which leaves N out, and has answered. Then N removes the
/// phone B, which holds no secret of the account. That does not count on A, so the person
/// is asked once more and sees which device it is.
#[test]
fn a_removal_by_a_device_that_the_list_leaves_out_is_told() {
    let mut n = devices(3);
    let new = n.len() - 1;
    let (ours, theirs) = two_sides(&n);
    hears(&mut n[A], &theirs);
    hears(&mut n[A], &ours);
    chooses(&mut n[A], theirs.to);
    assert_eq!(told(&n[A]), vec![]);
    let phone = n[B].id();
    let (from, to) = two(&mut n, new, A);
    revoke(&to.e, &mut to.db, &from.e, phone, T0 + 5);
    assert!(!counts_as_removed(&n[A], phone));

    let by_n = removed_by(&n[A], ours.by, true, &[phone]);
    assert_eq!(told(&n[A]), [K::IdentityContested]);
    let by_n = [by_n];
    assert_eq!(event(&n[A], K::IdentityContested).removed, by_n);
    assert_eq!(side(&n[A], ours.to).removals, by_n);
    chooses(&mut n[A], theirs.to);
    assert_eq!(told(&n[A]), vec![], "they knew of it this time");
    assert_eq!(side(&n[A], ours.to).removals.len(), 1, "and still see it");

    chooses(&mut n[A], ours.to);
    assert!(counts_as_removed(&n[A], phone));
    assert!(sides(&n[A]).iter().all(|s| s.removals.is_empty()));
}

/// **The renewed question says that both were removed** (D16), where the laptop removes N
/// in return.
#[test]
fn the_new_question_says_that_the_remover_was_removed_too() {
    let mut n = devices(2);
    let new = n.len() - 1;
    let (ours, theirs) = two_sides(&n);
    hears(&mut n[A], &theirs);
    hears(&mut n[A], &ours);
    chooses(&mut n[A], theirs.to);
    all_hear_the_removal(&mut n);
    let by = Some(n[A].e.described(n[A].db.conn(), &ours.by).unwrap());
    let doubt = |n: &Node| event(n, K::IdentityDoubted).removal.unwrap();
    let mut want = Removal {
        by,
        here: false,
        remover_removed: false,
    };
    assert_eq!(doubt(&n[A]), want);
    let (from, to) = two(&mut n, LAPTOP, A);
    revoke(&to.e, &mut to.db, &from.e, ours.by, T0 + 6);
    want.remover_removed = true;
    assert_eq!(doubt(&n[A]), want);
    assert_eq!(n[new].id(), ours.by);
}

/// The date is the time this device hears of another, by its own clock.
#[test]
fn a_device_is_dated_when_it_is_first_heard_of() {
    let mut n = devices(2);
    let false_one = made_up(&mut n, 70, "Mac");
    let theirs = false_one.replaces(&n);
    false_one.is_heard(&mut n[A], &theirs);
    let heard = |n: &Node| {
        let sql = "SELECT first_heard_ms FROM devices WHERE device_id = ?1";
        let id = false_one.node.id();
        let at = n.db.conn().query_row(sql, [&id[..]], |r| r.get(0));
        at.unwrap()
    };
    let first: Option<i64> = heard(&n[A]);
    assert_eq!(first, i64::try_from(T0 + 9).ok(), "when it came");
}

/// **Two ids that begin alike are written out.** A device chooses its own id.
#[test]
fn ids_that_begin_alike_are_shown_whole() {
    let n = devices(1);
    let conn = n[A].db.conn();
    let id = n[A].id();
    assert_eq!(n[A].e.short_id(conn, &id).unwrap().len(), 16);
    let mut alike = id;
    alike[15] ^= 1;
    conn.execute(
        "INSERT INTO devices (device_id, cert_blob, nickname, platform, created_at_ms)
         VALUES (?1, x'', 'A', 'macos', 1)",
        [&alike[..]],
    )
    .unwrap();
    let (one, other) = (
        n[A].e.short_id(conn, &id).unwrap(),
        n[A].e.short_id(conn, &alike).unwrap(),
    );
    assert_eq!((one.len(), other.len()), (32, 32));
    assert_ne!(one, other);
}

/// **A choice can be taken back** (D10). What was answered stays listed, without a notice,
/// and the person is asked again once when the maker of the one they took is removed.
#[test]
fn a_wrong_choice_has_a_way_back() {
    let mut n = devices(3);
    let new = n.len() - 1;
    let (ours, theirs) = two_sides(&n);
    for i in all_but(&n, LAPTOP) {
        hears(&mut n[i], &ours);
        hears(&mut n[i], &theirs);
    }
    chooses(&mut n[A], theirs.to);
    assert_eq!((head(&n[A]), told(&n[A])), (theirs.to, vec![]));
    all_hear_the_removal(&mut n);
    let (followed, other) = (side(&n[A], theirs.to), side(&n[A], ours.to));
    assert!(followed.followed && followed.needs_care());
    assert!(followed.maker_removed && !followed.answered);
    assert!(other.answered && !other.followed);
    assert_eq!(told(&n[A]), [K::IdentityDoubted]);
    chooses(&mut n[A], theirs.to);
    assert_eq!(told(&n[A]), vec![], "they knew it this time");

    chooses(&mut n[A], ours.to);
    assert_eq!((head(&n[A]), told(&n[A])), (ours.to, vec![]));
    assert_eq!(n[A].e.keychain.identity_id(), ours.to, "it has its share");
    assert_eq!(sides(&n[A]).len(), 2);
    let members = [A, B, new];
    talk(&mut n, &members);
    let task = n[new].write("after");
    talk(&mut n, &members);
    assert!(n[A].reads(task));
}

/// **Made-up makers do not push an honest one off the list, and only what was shown is
/// answered** (D11). A follows the laptop's, whose eight made-up devices each sign one
/// before N's arrives, and one more comes while the person reads.
#[test]
fn made_up_makers_do_not_hide_the_honest_one() {
    let mut n = devices(2);
    let (ours, theirs) = two_sides(&n);
    hears(&mut n[A], &theirs);
    for seed in 70..78 {
        let more = made_up(&mut n, seed, "Mac");
        let what = more.replaces(&n);
        more.is_heard(&mut n[A], &what);
    }
    hears(&mut n[A], &ours);
    let shown = sides(&n[A]);
    assert_eq!((shown.len(), hidden(&n[A])), (9, 1));
    assert_eq!(shown[1].identity_id, ours.to, "known before all of them");

    let late = made_up(&mut n, 90, "Mac");
    let what = late.replaces(&n);
    let id = |side| EntityRef::new(EntityKind::Identity, side);
    late.is_heard(&mut n[A], &what);
    let keep = Command::FollowIdentity {
        identity: id(theirs.to),
        shown: shown.iter().map(|s| id(s.identity_id)).collect(),
    };
    let Node { e, db } = &mut n[A];
    e.apply(db, keep).unwrap();
    assert_eq!(told(&n[A]).len(), 2, "the one not listed, and the late one");
    let left = sides(&n[A]);
    assert_eq!(left.iter().filter(|s| !s.answered).count(), 2);
    assert!(side(&n[A], ours.to).answered, "and it can still be chosen");
    chooses(&mut n[A], ours.to);
    assert_eq!((head(&n[A]), told(&n[A])), (ours.to, vec![]));
}

/// **A false removal of N makes a device wait, and it is told who did it** (D12). B, a
/// phone without any secret, removes N, and N removes B. A cannot tell which is right, and
/// says that both were removed.
#[test]
fn a_false_removal_names_who_did_it_and_that_it_was_removed_too() {
    let mut n = devices(3);
    let new = n.len() - 1;
    let ours = replaces(&n, new, &[LAPTOP, A, new], LOW);
    let (phone, honest) = (n[B].id(), n[new].id());
    let first = head(&n[A]);
    let (from, to) = two(&mut n, B, A);
    revoke(&to.e, &mut to.db, &from.e, honest, T0 + 5);
    let (from, to) = two(&mut n, new, A);
    revoke(&to.e, &mut to.db, &from.e, phone, T0 + 6);
    hears(&mut n[A], &ours);
    assert_eq!(
        (head(&n[A]), told(&n[A])),
        (first, vec![K::IdentityRefused])
    );
    let events = n[A].e.security_events(&n[A].db).unwrap();
    let event = events.into_iter().find(|e| e.kind == K::IdentityRefused);
    let phone_named = n[A].e.described(n[A].db.conn(), &phone).unwrap();
    assert!(phone_named.starts_with(&name_of(&n[A], phone)));
    let want = Removal {
        by: Some(phone_named.clone()),
        here: false,
        remover_removed: true,
    };
    assert_eq!(event.and_then(|e| e.removal), Some(want));
    let seen = side(&n[A], ours.to);
    assert_eq!(seen.maker_removed_by, Some(phone_named));
    assert!(seen.remover_removed && seen.needs_care());

    chooses(&mut n[A], ours.to);
    assert_eq!(head(&n[A]), ours.to);
    assert_eq!(n[A].e.keychain.identity_id(), ours.to);
}

/// **A made-up device's replacement is taken by a device that heard only of the removal**
/// (D13): it is not the removed one, and nothing tells it from a restored vault. The other
/// is told of when it arrives, both take the extra step, and the person can choose.
#[test]
fn a_made_up_makers_is_taken_after_the_removal_and_told_of() {
    let mut n = devices(2);
    let (ours, _) = two_sides(&n);
    all_hear_the_removal(&mut n);
    let false_one = made_up(&mut n, 70, "Mac");
    let theirs = false_one.replaces(&n);
    false_one.is_heard(&mut n[A], &theirs);
    assert_eq!(head(&n[A]), theirs.to, "what ADR-0089 leaves open");
    hears(&mut n[A], &ours);
    assert_eq!(told(&n[A]), [K::IdentityContested]);
    let (followed, honest) = (side(&n[A], theirs.to), side(&n[A], ours.to));
    assert!(followed.maker_new_after_removal && followed.needs_care());
    assert!(!honest.maker_removed && !honest.maker_new_after_removal);
    assert!(are_put_alike(&followed, &honest));
    chooses(&mut n[A], ours.to);
    assert_eq!(head(&n[A]), ours.to);
}

/// **What a device wrote before it chose a list without itself is readable by those that
/// get it** (D14), and what it writes after that too, under the keys it had. The devices
/// on that list make new keys that it does not get. So nothing is lost here but by pairing
/// again, which starts from an empty vault, and by a relay that was told of a removal.
#[test]
fn a_device_that_chooses_a_list_without_itself_still_sends_what_it_wrote() {
    let mut n = devices(2);
    let new = n.len() - 1;
    let (ours, theirs) = two_sides(&n);
    hears(&mut n[A], &theirs);
    hears(&mut n[new], &ours);
    hears(&mut n[new], &theirs);
    let before = n[new].write("not sent yet");
    chooses(&mut n[new], theirs.to);
    assert_ne!(n[new].e.keychain.identity_id(), theirs.to);
    let after = n[new].write("after the choice");
    talk(&mut n, &[A, new]);
    assert!(n[A].reads(before));
    assert!(n[A].reads(after));
}
