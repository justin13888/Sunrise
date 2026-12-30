//! Removing a device that holds the account's recovery key (ADR-0089 §5, issues #1645 and #1646).
//!
//! The founding device holds the identity's unwrapping key, and so does every vault
//! restored from the code. A removal that carries the successor to that key hands the
//! account to the device it removes.

use super::super::identity_rotation::{apply_control_at, build_transition};
use super::identity::{with_a_restored_vault, N};
use super::unheard::holds;
use super::*;

const LAPTOP: usize = FOUNDER;
const STREAMS: [[u8; 16]; 2] = [META_STREAM, PRIVATE_DOMAIN_BYTES];

/// `remover` removes `removed`, and everything `remover` wrote reaches it: the relay keeps
/// nothing back, and a build that ignores its removal reads what it can.
fn is_told_everything(n: &mut [Node], remover: usize, removed: usize) {
    let id = n[removed].id();
    n[remover].revoke(id);
    let (from, to) = two(n, remover, removed);
    for _ in 0..2 {
        deliver(&from.e, &from.db, &to.e, &mut to.db, false);
    }
}

fn it_is_shut_out(n: &mut [Node], remover: usize, removed: usize) {
    is_told_everything(n, remover, removed);
    assert_ne!(
        n[remover].e.keychain.identity_id(),
        n[removed].e.keychain.identity_id(),
        "the removed device signs as the account"
    );
    for stream in STREAMS {
        let key = writes_under(&mut n[remover], stream);
        assert!(
            !holds(&n[removed], stream, &key),
            "the removed device reads what is written after its removal"
        );
        assert!(holds(&n[remover], stream, &key));
    }
}

/// The founding device was removed from a vault restored from the code.
#[test]
fn a_restored_vault_shuts_out_the_founding_device() {
    it_is_shut_out(&mut with_a_restored_vault(), N, LAPTOP);
}

/// A vault restored from the code was removed from the founding device.
#[test]
fn the_founding_device_shuts_out_a_restored_vault() {
    it_is_shut_out(&mut with_a_restored_vault(), LAPTOP, N);
}

/// **The removed device opens no copy of the next identity in the record the relay keeps
/// of the replacements** (#1646). It is given that record and nothing else, so what it
/// can open there does not hang on a vault-meta key.
#[test]
fn the_chain_record_has_no_copy_for_the_removed_device() {
    for (remover, removed) in [(N, LAPTOP), (LAPTOP, N)] {
        let mut n = with_a_restored_vault();
        let device_id = EntityRef::new(EntityKind::Device, n[removed].id());
        let Node { e, db } = &mut n[remover];
        let reason = RevokeReason::Lost;
        let told = e
            .apply(db, Command::RevokeDevice { device_id, reason })
            .unwrap();
        let record = e.identity_chain_plan(db).unwrap().unwrap();
        let next = e.keychain.identity_id();

        let Node { e, db } = &mut n[removed];
        let _ = e.seed_identity_chain(db, &record);
        assert_ne!(e.keychain.identity_id(), next, "it opened the copy");
        assert!(told.recovery_code_retired, "the person is told");
    }
}

/// The row of `of` in the device list of `on`.
fn listed(n: &[Node], on: usize, of: usize) -> crate::queries::DeviceRow {
    let of = n[of].id();
    let Ok(QueryResult::Devices(rows)) = n[on].e.query(&n[on].db, Query::DeviceList) else {
        panic!("a device list")
    };
    rows.into_iter().find(|r| r.device_id == of).unwrap()
}

fn is_told_of_an_unfinished_removal(n: &Node) -> bool {
    let events = n.e.security_events(&n.db).unwrap();
    let kind = crate::alerts::SecurityEventKind::RemovalUnfinished;
    events.iter().any(|e| e.kind == kind)
}

fn paired_here(n: &mut [Node], on: usize, device: usize) {
    let id = n[device].id();
    n[on]
        .db
        .with_tx(|tx| Engine::note_paired_here(tx, &id))
        .unwrap();
}

/// **A device that was removed before and may hold the code keeps it from being carried
/// again** (#1645). An older build removed the laptop and sealed the next identity to the
/// code. The removal of a device that N paired itself then retires the code, and so does
/// nothing before it.
#[test]
fn a_removal_retires_the_code_for_a_device_removed_before() {
    let mut n = with_a_restored_vault();
    paired_here(&mut n, N, A);
    paired_here(&mut n, N, B);
    assert!(!listed(&n, N, A).removal_retires_code);
    let laptop = n[LAPTOP].id();
    let Node { e, db } = &mut n[N];
    revoke(&*e, db, &*e, laptop, T0 + 5);
    e.rotate_identity(db, Some(laptop), true).unwrap();
    settle_with(&mut n, false);

    assert!(listed(&n, N, A).removal_retires_code);
    let Node { e, db } = &mut n[N];
    let keep_recovery_code = true;
    let kept = e.apply(db, Command::RotateIdentity { keep_recovery_code });
    assert!(matches!(kept, Err(EngineError::Invalid(_))));
    it_is_shut_out(&mut n, N, A);
    let next = n[N].e.keychain.identity_id();
    let (from, to) = two(&mut n, N, LAPTOP);
    deliver(&from.e, &from.db, &to.e, &mut to.db, false);
    assert_ne!(n[LAPTOP].e.keychain.identity_id(), next);

    // And it is done with: the code of now is not the laptop's.
    assert!(!listed(&n, N, B).removal_retires_code);
}

/// **A removal that another device finished is not told of**, though this one cannot know
/// that the removed device was paired there and holds no secret.
#[test]
fn a_removal_that_another_device_finished_is_not_told_of() {
    let mut n = with_a_restored_vault();
    paired_here(&mut n, LAPTOP, A);
    let device_id = EntityRef::new(EntityKind::Device, n[A].id());
    let reason = RevokeReason::Lost;
    let Node { e, db } = &mut n[LAPTOP];
    let said = e
        .apply(db, Command::RevokeDevice { device_id, reason })
        .unwrap();
    assert!(!said.recovery_code_retired);
    settle_with(&mut n, false);
    assert!(n[N]
        .e
        .is_revoked(n[N].db.conn(), device_id.bytes())
        .unwrap());
    assert!(!listed(&n, N, A).removal_unfinished);
    assert!(!is_told_of_an_unfinished_removal(&n[N]));
}

/// **A device cannot make itself look shut out.** The laptop replaces the identity, keeps
/// the code from it and leaves itself out: it holds the secret of what it made.
#[test]
fn a_device_that_leaves_itself_out_is_not_taken_for_shut_out() {
    let mut n = with_a_restored_vault();
    let roster = [&n[N].e, &n[A].e];
    let (op, to) = build_transition(&n[LAPTOP].e, &roster, false, T0);
    let laptop = n[LAPTOP].id();
    let Node { e, db } = &mut n[N];
    apply_control_at(e, db, &op, &laptop, Hlc::at(T0 + 1), 2);
    assert_eq!(e.current_identity(db.conn()).unwrap().identity_id, to);
    assert!(e.may_hold_the_code(db.conn(), &laptop).unwrap());
}

/// **A phone that removes the founding device says that the identity is still the same,
/// and N finishes it** by removing that device again. N is told as long as it has not.
#[test]
fn a_removal_by_a_phone_is_finished_by_a_device_that_can() {
    let mut n = with_a_restored_vault();
    assert!(listed(&n, A, LAPTOP).removal_leaves_identity);
    assert!(!listed(&n, N, LAPTOP).removal_leaves_identity);
    let device_id = EntityRef::new(EntityKind::Device, n[LAPTOP].id());
    let reason = RevokeReason::Lost;
    let Node { e, db } = &mut n[A];
    let said = e
        .apply(db, Command::RevokeDevice { device_id, reason })
        .unwrap();
    assert!(said.identity_not_replaced && !said.recovery_code_retired);
    assert!(!is_told_of_an_unfinished_removal(&n[N]));
    settle_with(&mut n, false);

    assert!(is_told_of_an_unfinished_removal(&n[N]));
    assert!(listed(&n, N, LAPTOP).removal_unfinished);
    assert!(
        !is_told_of_an_unfinished_removal(&n[A]),
        "it cannot finish it"
    );
    it_is_shut_out(&mut n, N, LAPTOP);
    assert!(!is_told_of_an_unfinished_removal(&n[N]));
    settle_with(&mut n, false);
    assert!(!listed(&n, A, LAPTOP).removal_leaves_identity);
}

/// **A device that somebody removed and the identity in force still names** is told of
/// where it can be removed again. Here the one who removed it was removed itself.
#[test]
fn a_removed_device_in_the_replacement_that_is_followed_is_told_of() {
    let mut n = with_a_restored_vault();
    paired_here(&mut n, N, B);
    paired_here(&mut n, N, A);
    let (a, b) = (n[A].id(), n[B].id());
    n[A].revoke(b);
    settle_with(&mut n, false);
    assert!(
        !listed(&n, N, B).removal_unfinished,
        "it has no secret to keep"
    );
    n[N].revoke(a);
    let Node { e, db } = &mut n[N];
    let sql = "DELETE FROM device_revocations WHERE device_id = ?";
    db.conn().execute(sql, [&b[..]]).unwrap();
    let head = e.current_identity(db.conn()).unwrap().identity_id;
    let named = "UPDATE devices SET identity_id = ?1 WHERE device_id = ?2";
    db.conn().execute(named, [&head[..], &b[..]]).unwrap();
    assert!(listed(&n, N, B).removal_unfinished);
    assert!(is_told_of_an_unfinished_removal(&n[N]));
}
