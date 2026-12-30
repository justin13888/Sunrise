//! A device certified by an account identity that was since replaced (#1643).
//!
//! N, a vault restored from the recovery code, removes the founding laptop, which
//! replaces the identity. Everybody hears both, and the relay holds nothing back. The
//! laptop then makes up a device with the old identity's secret, which no revocation
//! names. The second half is about the devices of the account that were away meanwhile.

use super::counter::{asks_for_a_share, shared_at};
use super::early::sealed_to;
use super::identity::{pass_but, replaces_the_identity, with_a_restored_vault, N};
use super::unheard::{holds, rotate};
use super::unknown_identity::made_up;
use super::*;
use crate::engine::tests::share_grant::{work_stream, Recipient as Person};

const LAPTOP: usize = FOUNDER;
const C: usize = B;
const MEMBERS: [usize; 3] = [A, C, N];

/// The account after all of that, a Stream of it, and the made-up device, which every
/// member has the certificate of.
fn removed_and_heard(retired: bool) -> (Vec<Node>, EntityRef, Node) {
    let mut n = with_a_restored_vault();
    let Node { e, db } = &mut n[N];
    let stream = work_stream(e, db);
    writes_under(&mut n[N], *stream.bytes());
    settle_with(&mut n, false);
    let plan = plan_of(&mut n[LAPTOP]);
    let bundle = n[LAPTOP].e.seal_key_bundle(&plan).unwrap();
    let mut new = made_up(&bundle);
    for from in &n {
        trust(&new.e, &mut new.db, &from.e);
        deliver(&from.e, &from.db, &new.e, &mut new.db, false);
    }
    let id = n[LAPTOP].id();
    n[N].revoke(id);
    // N does not know that the laptop has the recovery code too, so the removal replaces
    // the identity and keeps the code (ADR-0070). The user can replace the code as well.
    if retired {
        replaces_the_identity(&mut n);
    }
    settle_with(&mut n, false);
    for i in MEMBERS {
        assert!(n[i].e.is_read_bounded(n[i].db.conn(), &id).unwrap());
    }
    to_the_members(&new, &mut n);
    (n, stream, new)
}

fn to_the_members(from: &Node, n: &mut [Node]) {
    for i in MEMBERS {
        let to = &mut n[i];
        deliver(&from.e, &from.db, &to.e, &mut to.db, false);
        let sql = "SELECT count(*) FROM devices WHERE device_id = ?";
        let id = from.id();
        let known: i64 = (to.db.conn().query_row(sql, [&id[..]], |r| r.get(0))).unwrap();
        assert_eq!(known, 1, "its ops are applied");
    }
}

/// A key `by` made, sealed to `to` as the key of the epoch after the highest `to` has. It
/// says that the key goes with the identity in force.
fn plants(by: &mut Node, to: &mut Node, stream: [u8; 16]) -> StreamKey {
    let key = StreamKey::from_bytes([0x77; 32]);
    let held = to.held();
    let top = held.iter().filter(|(s, _)| *s == stream).map(|(_, e)| *e);
    let epoch = top.max().unwrap() + 1;
    let (to_id, to_pub) = (to.id(), to.e.keychain.device_dh_pub());
    let identity = to.e.keychain.identity_id();
    let Node { e, db } = by;
    let hpke_ciphertext = e
        .keychain
        .seal_key_envelope(&to_pub, &stream, epoch, &key, e.rng.as_ref())
        .unwrap();
    let op = InnerOp::KeyEnvelope(KeyEnvelopePayload {
        stream_id: stream,
        epoch,
        recipient: Recipient::Device(to_id),
        key_id: stream_key_id(&key),
        hpke_ciphertext,
        held_by: vec![KeyHolder {
            device_id: e.keychain.device_id(),
        }],
        after: Vec::new(),
        identity: Some(identity),
    });
    db.with_tx(|tx| {
        let genesis = e.keychain.meta_genesis_tx(tx)?;
        e.emit_control_op(tx, &op, T0, genesis.as_ref())
    })
    .unwrap();
    key
}

/// **Nobody writes under a key it made**, on a Stream or on the vault-meta stream.
#[test]
fn nobody_writes_under_a_key_of_a_made_up_device() {
    for retired in [false, true] {
        writes_under_no_key_of_it(retired);
    }
}

fn writes_under_no_key_of_it(retired: bool) {
    let (mut n, stream, mut new) = removed_and_heard(retired);
    for stream in [*stream.bytes(), META_STREAM] {
        let mut key = None;
        for i in MEMBERS {
            key = Some(plants(&mut new, &mut n[i], stream));
        }
        let key = key.unwrap();
        to_the_members(&new, &mut n);
        for i in MEMBERS {
            let has = n[i]
                .held()
                .iter()
                .any(|(s, epoch)| *s == stream && holds(&n[i], stream, &(*epoch, key.clone())));
            assert!(has, "member {i} reads with it");
            assert!(writes_under(&mut n[i], stream).1 != key, "member {i}");
        }
    }
}

/// **A share it granted gets no later key**: not at a rotation, not because it asks, and
/// not where a member of an earlier build has sealed that share a key already.
#[test]
fn a_share_of_a_made_up_device_gets_no_key() {
    for (sealed_before, retired) in [(false, false), (false, true), (true, false), (true, true)] {
        let (mut n, stream, mut new) = removed_and_heard(retired);
        let own = Person::new(0x31);
        let Node { e, db } = &mut new;
        e.share_stream(db, stream, &own.person(), own.dh.public_bytes(), None)
            .unwrap();
        let granted = own_meta_ops_of(&new, |op| matches!(op, InnerOp::ShareGrant(_)));
        if sealed_before {
            let Some(InnerOp::ShareGrant(mut p)) = granted.into_iter().next() else {
                panic!("it granted one");
            };
            p.reseal = true;
            let Node { e, db } = &mut n[N];
            db.with_tx(|tx| e.emit_control_op(tx, &InnerOp::ShareGrant(p), T0, None))
                .unwrap();
        }
        to_the_members(&new, &mut n);
        rotate(&mut n[N], *stream.bytes());
        let (epoch, key) = writes_under(&mut n[N], *stream.bytes());
        asks_for_a_share(&mut new, stream, (epoch, &key), &own);
        to_the_members(&new, &mut n);
        assert!(!shared_at(&n[N]).contains(&epoch), "{sealed_before}");
        let listed = n[N].e.stream_shares(&n[N].db, stream).unwrap();
        assert!(listed.is_empty(), "{sealed_before}");
    }
}

fn own_meta_ops_of(n: &Node, want: impl Fn(&InnerOp) -> bool) -> Vec<InnerOp> {
    super::passed_on::own_meta_ops(n)
        .iter()
        .filter_map(|op| {
            let inner = n.e.keychain.open_op(op).ok()?;
            crate::inner_op::decode_inner_op(&inner).ok()
        })
        .filter(want)
        .collect()
}

/// **It ends no share of a member's.**
#[test]
fn a_made_up_device_ends_no_share() {
    let (mut n, stream, mut new) = removed_and_heard(false);
    let ada = Person::new(0x32);
    let Node { e, db } = &mut n[N];
    e.share_stream(db, stream, &ada.person(), ada.dh.public_bytes(), None)
        .unwrap();
    let end = InnerOp::ShareRevoke(crate::control_op::ShareRevokePayload {
        stream_id: *stream.bytes(),
        recipient_identity_id: ada.identity_id(),
        effective_at_ms: T0 + 1,
        unknown: sunrise_domain::Unknowns::new(),
    });
    let Node { e, db } = &mut new;
    e.hlc.observe(n[N].e.hlc.peek()).unwrap();
    db.with_tx(|tx| e.emit_control_op(tx, &end, T0, None))
        .unwrap();
    to_the_members(&new, &mut n);
    assert_eq!(n[N].e.stream_shares(&n[N].db, stream).unwrap().len(), 1);
}

/// **It removes nobody**, by its own word or by claiming a removal of its own.
#[test]
fn a_made_up_device_removes_nobody() {
    let (mut n, _, mut new) = removed_and_heard(false);
    let (a, c) = (n[A].id(), n[C].id());
    let revoke = |device: [u8; 16]| {
        InnerOp::DeviceRevoke(crate::control_op::DeviceRevokePayload {
            revoked_device_id: device,
            reason_code: RevokeReason::Lost,
        })
    };
    let claim = InnerOp::DeviceReadBound(crate::control_op::DeviceReadBoundPayload {
        device_id: c,
        basis: new.id(),
    });
    let Node { e, db } = &mut new;
    db.with_tx(|tx| {
        e.require_in_tx(tx, crate::feature::READ_BOUND_FEATURE, T0)?;
        for op in [revoke(a), revoke(c), claim] {
            e.emit_control_op(tx, &op, T0, None)?;
        }
        Ok(())
    })
    .unwrap();
    to_the_members(&new, &mut n);
    for i in MEMBERS {
        for device in [a, c] {
            let conn = n[i].db.conn();
            assert!(!n[i].e.is_read_bounded(conn, &device).unwrap(), "{i}");
        }
        // Nor does a feature wait for it to say that it knows it.
        let lacking = n[i].e.devices_lacking(n[i].db.conn(), "x").unwrap();
        assert!(!lacking.contains(&new.id()));
    }
    // And A, which it claims to have removed, can still remove another.
    let r = n[super::R].id();
    n[A].revoke(r);
    settle_with(&mut n[1..], false);
    for i in MEMBERS {
        let revoked = n[i].e.is_revoked(n[i].db.conn(), &r).unwrap();
        assert!(revoked, "{i}");
    }
}

/// **A share a removed device had ended stays ended.** N granted it.
#[test]
fn a_share_the_removed_device_ended_does_not_come_back() {
    let mut n = with_a_restored_vault();
    let Node { e, db } = &mut n[N];
    let stream = work_stream(e, db);
    let ada = Person::new(0x32);
    e.share_stream(db, stream, &ada.person(), ada.dh.public_bytes(), None)
        .unwrap();
    settle_with(&mut n, false);
    let Node { e, db } = &mut n[LAPTOP];
    e.revoke_share(db, stream, ada.identity_id()).unwrap();
    settle_with(&mut n, false);
    let laptop = n[LAPTOP].id();
    let before = shared_at(&n[N]).len();
    n[N].revoke(laptop);
    settle_with(&mut n, false);
    for i in MEMBERS {
        assert!(n[i].e.stream_shares(&n[i].db, stream).unwrap().is_empty());
    }
    assert_eq!(shared_at(&n[N]).len(), before, "no key since");
}

/// Whether `n` counts `device` as a member, and seals to it.
fn is_member(n: &mut Node, device: [u8; 16]) -> bool {
    let Node { e, db } = n;
    let members = db.with_tx(|tx| e.members(tx)).unwrap();
    members.iter().any(|(id, _)| *id == device)
}

/// **A device that was away when the identity was replaced is still one of the account's.**
/// N had its certificate, so the replacement has a new one for it. What it wrote before it
/// heard is read, also under keys it made meanwhile. A certificate of its own that is
/// older and arrives later takes nothing back. A share the laptop had granted goes on.
#[test]
fn a_device_that_was_away_is_still_a_member() {
    let mut n = with_a_restored_vault();
    let Node { e, db } = &mut n[LAPTOP];
    let stream = work_stream(e, db);
    let ada = Person::new(0x32);
    e.share_stream(db, stream, &ada.person(), ada.dh.public_bytes(), None)
        .unwrap();
    settle_with(&mut n, false);
    // The recovery code is replaced, and nobody is removed.
    replaces_the_identity(&mut n);
    let key = {
        rotate(&mut n[C], *stream.bytes());
        writes_under(&mut n[C], *stream.bytes())
    };
    let task = {
        let Node { e, db } = &mut n[C];
        let draft = TaskDraft {
            title: "while away".into(),
            stream_id: Some(stream),
            ..Default::default()
        };
        e.apply(db, Command::CreateTask(draft)).unwrap().entity
    };
    pass_but(&mut n, A, &[]);
    let old = n[C].e.keychain.identity_id();
    n[C].publish_cert();
    let c = n[C].id();
    for i in [A, N] {
        let (from, to) = two(&mut n, C, i);
        assert_ne!(old, to.e.keychain.identity_id());
        deliver(&from.e, &from.db, &to.e, &mut to.db, false);
        assert!(is_member(to, c), "member {i}");
        assert!(to.reads(task), "member {i}");
        assert!(holds(to, *stream.bytes(), &key));
    }
    // It hears, and goes on with the others.
    settle_with(&mut n, false);
    assert_eq!(n[C].e.keychain.identity_id(), n[N].e.keychain.identity_id());
    rotate(&mut n[N], *stream.bytes());
    settle_with(&mut n, false);
    let live = writes_under(&mut n[N], *stream.bytes());
    for i in [LAPTOP, A, C] {
        assert_eq!(writes_under(&mut n[i], *stream.bytes()), live, "device {i}");
        assert_eq!(n[i].e.stream_shares(&n[i].db, stream).unwrap().len(), 1);
    }
    assert!(shared_at(&n[N]).contains(&live.0), "Ada reads on");
}

/// **A device that was paired meanwhile loses nothing it wrote, and is paired again.** N
/// had not heard of it, so no replacement could name it. N cannot tell it from one that
/// whoever has the old code made up. Only the user can.
#[test]
fn what_a_device_paired_meanwhile_wrote_is_read() {
    let mut n = with_a_restored_vault();
    let paired = joiner(&mut n[LAPTOP], 12);
    n.push(paired);
    let new = n.len() - 1;
    replaces_the_identity(&mut n);
    let task = n[new].write("on the new phone");
    settle_with(&mut n, false);
    let id = n[new].id();
    for i in [LAPTOP, A, C, N] {
        assert!(n[i].reads(task), "device {i}");
        assert!(!is_member(&mut n[i], id), "device {i}");
        assert!(!n[i].e.is_read_bounded(n[i].db.conn(), &id).unwrap());
    }
    // It goes on writing what they read, and does not make a key for each.
    let first = writes_under(&mut n[new], PRIVATE_DOMAIN_BYTES).0;
    let later = n[new].write("and more");
    assert_eq!(writes_under(&mut n[new], PRIVATE_DOMAIN_BYTES).0, first);
    settle_with(&mut n, false);
    assert!(n[N].reads(later));
    // Once N's identity certifies it, it is a member, with every key.
    let cert = certified_by_n(&n, new);
    let Node { e, db } = &mut n[new];
    db.with_tx(|tx| e.emit_control_op(tx, &InnerOp::DeviceCertPublish(cert), T0, None))
        .unwrap();
    let live = writes_under(&mut n[N], PRIVATE_DOMAIN_BYTES);
    let (from, to) = two(&mut n, new, N);
    deliver(&from.e, &from.db, &to.e, &mut to.db, false);
    assert!(is_member(&mut n[N], id));
    assert!(sealed_to(&n[N], &live.1, &n[new]) > 0);
}

/// The certificate a pairing with N gives `n[of]`.
fn certified_by_n(n: &[Node], of: usize) -> Vec<u8> {
    let to = &n[of].e.keychain;
    n[N].e
        .keychain
        .certify_for_test(to.device_id(), to.device_signing_pub(), to.device_dh_pub())
}

/// **Who is a member does not turn on which of two replacements came first.**
#[test]
fn members_are_the_last_replacements_whatever_order_they_came_in() {
    let mut n = with_a_restored_vault();
    replaces_the_identity(&mut n);
    let first = super::passed_on::own_meta_ops(&n[N]).pop_transition(&n[N]);
    replaces_the_identity(&mut n);
    let c = n[C].id();
    for op in super::passed_on::own_meta_ops(&n[N]) {
        if op != first {
            let Node { e, db } = &mut n[A];
            let _ = e.apply_remote_all(db, &op);
        }
    }
    let Node { e, db } = &mut n[A];
    e.apply_remote_all(db, &first).unwrap();
    let head = n[A].e.current_identity(n[A].db.conn()).unwrap().identity_id;
    assert_eq!(head, n[N].e.keychain.identity_id());
    assert!(is_member(&mut n[A], c));
}

trait PopTransition {
    fn pop_transition(self, by: &Node) -> Vec<u8>;
}

impl PopTransition for Vec<Vec<u8>> {
    /// The last replacement of the identity among these.
    fn pop_transition(self, by: &Node) -> Vec<u8> {
        let is_one = |op: &Vec<u8>| {
            let inner = by.e.keychain.open_op(op).unwrap();
            let op = crate::inner_op::decode_inner_op(&inner);
            matches!(op, Ok(InnerOp::IdentityTransition(_)))
        };
        self.into_iter().rfind(is_one).unwrap()
    }
}

/// **A request that waited for a replacement is answered once it is there** (D3), by a
/// device that can sign afterwards too. The replacement keeps the recovery code.
#[test]
fn a_request_is_answered_once_the_identity_is_heard_of() {
    let mut n = with_a_restored_vault();
    let Node { e, db } = &mut n[LAPTOP];
    let stream = work_stream(e, db);
    let ada = Person::new(0x32);
    e.share_stream(db, stream, &ada.person(), ada.dh.public_bytes(), None)
        .unwrap();
    settle_with(&mut n, false);
    let Node { e, db } = &mut n[N];
    let keep_recovery_code = true;
    e.apply(db, Command::RotateIdentity { keep_recovery_code })
        .unwrap();
    pass_but(&mut n, A, &[]);
    rotate(&mut n[A], *stream.bytes());
    let (epoch, key) = writes_under(&mut n[A], *stream.bytes());
    let (a, laptop) = two(&mut n, A, LAPTOP);
    deliver(&a.e, &a.db, &laptop.e, &mut laptop.db, false);
    assert!(holds(laptop, *stream.bytes(), &(epoch, key)));
    assert!(!shared_at(laptop).contains(&epoch), "it has not heard");
    pass_but(&mut n, LAPTOP, &[]);
    assert!(n[LAPTOP].e.keychain.can_rotate_identity());
    assert!(shared_at(&n[LAPTOP]).contains(&epoch), "it has");
}
