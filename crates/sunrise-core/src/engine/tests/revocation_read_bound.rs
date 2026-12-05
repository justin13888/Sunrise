//! Read-bound claims (ADR-0078, issue #1246): a replica claims what its own
//! fold bounded, and a replica believes the claim of a sender nothing revokes
//! while the ordinary pair it names is live.

use super::revocation::REVOKE_TARGETS_PER_SENDER;
use super::*;
use crate::control_op::{
    DeviceFeaturesPayload, DeviceReadBoundPayload, DeviceRevokeWithdrawPayload,
};
use crate::feature::READ_BOUND_FEATURE;

fn engines(n: u8) -> Vec<Engine> {
    (1..=n)
        .map(|i| engine_seeded(ROOT, [i; 32], Arc::new(FakeClock(PLMutex::new(T0)))))
        .collect()
}

/// Apply `op` from `sender` to `receiver`, through the path a synced control
/// op takes.
fn deliver(receiver: &Engine, db: &mut Db, sender: &[u8; 16], op: &InnerOp, hlc_ms: u64) {
    let hlc = Hlc::at(hlc_ms);
    db.with_tx(|tx| {
        receiver
            .apply_control_op(tx, op, sender, hlc, hlc.physical_ms, 1)
            .map(|_| ())
    })
    .unwrap();
}

/// `sender` claims its fold bounded `device` from the pair `(basis, device)`.
fn claim(receiver: &Engine, db: &mut Db, sender: &Engine, device: [u8; 16], basis: [u8; 16]) {
    let op = InnerOp::DeviceReadBound(DeviceReadBoundPayload {
        device_id: device,
        basis,
    });
    deliver(
        receiver,
        db,
        &sender.keychain.device_id(),
        &op,
        T0 + 500_000,
    );
}

/// Every `device.read_bound` op `db`'s owner logged, oldest first.
fn claims_logged(owner: &Engine, db: &Db) -> Vec<DeviceReadBoundPayload> {
    let mut stmt = db
        .conn()
        .prepare("SELECT op_id FROM ops WHERE inner_kind = 'device.read_bound' ORDER BY rowid")
        .unwrap();
    let ids: Vec<Vec<u8>> = stmt
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    ids.iter()
        .map(|id| {
            let env = env_bytes(db, &to16(id).unwrap());
            match decode_inner_op(&owner.keychain.open_op(&env).unwrap()).unwrap() {
                InnerOp::DeviceReadBound(p) => p,
                other => panic!("a device.read_bound op holds {other:?}"),
            }
        })
        .collect()
}

/// Deliver every claim `from` logged to `to`, as sync would.
pub(super) fn deliver_claims(from: &Engine, from_db: &Db, to: &Engine, to_db: &mut Db) {
    for p in claims_logged(from, from_db) {
        deliver(
            to,
            to_db,
            &from.keychain.device_id(),
            &InnerOp::DeviceReadBound(p),
            T0 + 400_000,
        );
    }
}

fn from_claim(db: &Db, device: &[u8; 16]) -> Option<bool> {
    db.conn()
        .query_row(
            "SELECT from_claim FROM device_read_bounds WHERE device_id = ?",
            params![&device[..]],
            |r| r.get(0),
        )
        .optional()
        .unwrap()
}

fn stored_claims(db: &Db) -> i64 {
    db.conn()
        .query_row("SELECT count(*) FROM device_read_bound_claims", [], |r| {
            r.get(0)
        })
        .unwrap()
}

/// The replica whose fold bounded C claims it, naming A's pair, in the
/// transaction that bounded it, and the vault comes to require the feature
/// first. Another fold claims it no second time.
#[test]
fn a_replica_claims_what_its_own_fold_bounds_naming_the_pair() {
    let devs = engines(4);
    let (a, c, rep) = (&devs[0], &devs[2], &devs[3]);
    let (a_id, c_id) = (a.keychain.device_id(), c.keychain.device_id());
    let mut db = db_root(ROOT);
    revoke(rep, &mut db, a, c_id, T0);
    assert!(rep.vault_requires(db.conn(), READ_BOUND_FEATURE).unwrap());
    assert_eq!(
        claims_logged(rep, &db),
        vec![DeviceReadBoundPayload {
            device_id: c_id,
            basis: a_id
        }]
    );
    // Another fold claims nothing again.
    revoke(rep, &mut db, a, c_id, T0 + 1_000);
    assert_eq!(claims_logged(rep, &db).len(), 1, "a bound is claimed once");
}

/// T2: a claim from a sender the fold gates bounds nothing, and it is kept,
/// so it would count if the sender's revoker were itself revoked.
#[test]
fn a_revoked_senders_claim_is_discarded() {
    let devs = engines(4);
    let (a, b, c, rep) = (&devs[0], &devs[1], &devs[2], &devs[3]);
    let (a_id, c_id) = (a.keychain.device_id(), c.keychain.device_id());
    let mut db = db_root(ROOT);
    revoke(rep, &mut db, b, a_id, T0);
    revoke(rep, &mut db, a, c_id, T0 + 60_000);
    assert_eq!(read_bound_row(&db, &c_id), None, "A -> C is gated here");
    claim(rep, &mut db, a, c_id, a_id);
    assert_eq!(
        read_bound_row(&db, &c_id),
        None,
        "A is revoked, so its word bounds nothing"
    );
    let kept: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM device_read_bound_claims WHERE sender = ?",
            params![&a_id[..]],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kept, 1, "the claim is stored all the same");
}

/// T3: a bound written by a claim is marked and never claimed onward, so it
/// is believed only on its own sender's standing.
#[test]
fn a_believed_claim_is_not_claimed_again() {
    let devs = engines(5);
    let (a, b, c, rep, wit) = (&devs[0], &devs[1], &devs[2], &devs[3], &devs[4]);
    let (a_id, c_id) = (a.keychain.device_id(), c.keychain.device_id());
    let mut db = db_root(ROOT);
    revoke(rep, &mut db, b, a_id, T0);
    revoke(rep, &mut db, a, c_id, T0 + 60_000);
    let before = claims_logged(rep, &db);
    claim(rep, &mut db, wit, c_id, a_id);
    assert!(read_bound_row(&db, &c_id).is_some(), "S's word bounds C");
    assert_eq!(from_claim(&db, &c_id), Some(true));
    assert_eq!(
        claims_logged(rep, &db),
        before,
        "this replica does not repeat S's claim as its own"
    );
}

/// T5: a claim whose basis pair its author withdrew bounds nothing, because
/// no live pair names the device.
#[test]
fn a_claim_on_a_withdrawn_pair_bounds_nothing() {
    let devs = engines(5);
    let (a, b, c, rep, wit) = (&devs[0], &devs[1], &devs[2], &devs[3], &devs[4]);
    let (a_id, c_id) = (a.keychain.device_id(), c.keychain.device_id());
    let mut db = db_root(ROOT);
    revoke(rep, &mut db, b, a_id, T0);
    revoke(rep, &mut db, a, c_id, T0 + 60_000);
    let withdraw = InnerOp::DeviceRevokeWithdraw(DeviceRevokeWithdrawPayload {
        revoked_device_id: c_id,
    });
    deliver(rep, &mut db, &a_id, &withdraw, T0 + 120_000);
    claim(rep, &mut db, wit, c_id, a_id);
    assert_eq!(read_bound_row(&db, &c_id), None);
}

/// A claim that arrives before the pair it names waits in the ledger and
/// bounds the device once the pair lands, gated or not: whether a claim is
/// believed does not depend on its arrival order.
#[test]
fn a_claim_waits_for_its_pair() {
    let devs = engines(5);
    let (a, b, c, rep, wit) = (&devs[0], &devs[1], &devs[2], &devs[3], &devs[4]);
    let (a_id, c_id) = (a.keychain.device_id(), c.keychain.device_id());
    let mut db = db_root(ROOT);
    revoke(rep, &mut db, b, a_id, T0);
    claim(rep, &mut db, wit, c_id, a_id);
    assert_eq!(read_bound_row(&db, &c_id), None, "no pair names C yet");
    revoke(rep, &mut db, a, c_id, T0 + 60_000);
    assert!(read_bound_row(&db, &c_id).is_some());
}

/// A claim naming its own sender is refused and not stored (§3 (iii)).
#[test]
fn a_claim_naming_its_sender_is_refused() {
    let devs = engines(3);
    let (a, wit, rep) = (&devs[0], &devs[1], &devs[2]);
    let (a_id, s_id) = (a.keychain.device_id(), wit.keychain.device_id());
    let mut db = db_root(ROOT);
    revoke(rep, &mut db, a, s_id, T0);
    claim(rep, &mut db, wit, s_id, a_id);
    assert_eq!(stored_claims(&db), 1, "only this replica's own claim of S");
}

/// A replica the ledger revokes claims nothing, even for a bound its own fold
/// writes.
#[test]
fn a_gated_replica_claims_nothing() {
    let devs = engines(4);
    let (a, c, x, rep) = (&devs[0], &devs[2], &devs[1], &devs[3]);
    let (c_id, r_id) = (c.keychain.device_id(), rep.keychain.device_id());
    let mut db = db_root(ROOT);
    revoke(rep, &mut db, x, r_id, T0);
    revoke(rep, &mut db, a, c_id, T0 + 60_000);
    assert!(read_bound_row(&db, &c_id).is_some());
    assert!(
        claims_logged(rep, &db).is_empty(),
        "a replica another device revoked does not speak for the account"
    );
}

/// The backlog: a bound written while another device lacked the feature is
/// not claimed, and the vault does not require the feature over that device's
/// head. Once it advertises the feature, the fold requires it and claims the
/// bound it already held.
#[test]
fn a_bound_held_before_the_vault_requires_the_feature_is_claimed_once_it_does() {
    let devs = engines(4);
    let (a, c, d, rep) = (&devs[0], &devs[2], &devs[1], &devs[3]);
    let (a_id, c_id) = (a.keychain.device_id(), c.keychain.device_id());
    let mut db = db_root(ROOT);
    trust(rep, &mut db, d);
    revoke(rep, &mut db, a, c_id, T0);
    assert!(read_bound_row(&db, &c_id).is_some());
    assert!(!rep.vault_requires(db.conn(), READ_BOUND_FEATURE).unwrap());
    assert!(
        claims_logged(rep, &db).is_empty(),
        "D could not read a claim"
    );

    let features = InnerOp::DeviceFeatures(DeviceFeaturesPayload {
        features: rep.features.iter().map(|f| f.id.to_owned()).collect(),
        unknown: Unknowns::new(),
    });
    deliver(rep, &mut db, &d.keychain.device_id(), &features, T0 + 1_000);
    assert!(rep.vault_requires(db.conn(), READ_BOUND_FEATURE).unwrap());
    assert_eq!(
        claims_logged(rep, &db),
        vec![DeviceReadBoundPayload {
            device_id: c_id,
            basis: a_id
        }]
    );
}

/// §6: a sender keeps at most `REVOKE_TARGETS_PER_SENDER` claims, the newest.
#[test]
fn a_senders_claims_are_capped() {
    let devs = engines(3);
    let (a, wit, rep) = (&devs[0], &devs[1], &devs[2]);
    let a_id = a.keychain.device_id();
    let s_id = wit.keychain.device_id();
    let mut db = db_root(ROOT);
    let cap = u64::try_from(REVOKE_TARGETS_PER_SENDER).unwrap();
    for i in 0..=cap {
        let mut device = [0x40u8; 16];
        device[..8].copy_from_slice(&i.to_be_bytes());
        let op = InnerOp::DeviceReadBound(DeviceReadBoundPayload {
            device_id: device,
            basis: a_id,
        });
        deliver(rep, &mut db, &s_id, &op, T0 + i);
    }
    assert_eq!(stored_claims(&db), REVOKE_TARGETS_PER_SENDER);
    let oldest: i64 = db
        .conn()
        .query_row(
            "SELECT min(op_hlc_ms) FROM device_read_bound_claims",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(oldest, i64::try_from(T0 + 1).unwrap(), "the oldest went");
}
