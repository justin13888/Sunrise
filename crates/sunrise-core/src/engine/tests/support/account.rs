//! An account of paired devices whose keys are random, and the deliveries
//! between them: the harness for what one device can open of what another
//! sent it.

use super::*;

/// One device and its vault. Its keys are random, so an epoch it was not sent
/// is one it cannot open: the derived test keys open every epoch and hide it.
pub(in crate::engine::tests) struct Node {
    pub(in crate::engine::tests) e: Engine,
    pub(in crate::engine::tests) db: Db,
}

impl Node {
    /// `e` on an empty vault that says which device it is of, as opening one does.
    pub(in crate::engine::tests) fn new(e: Engine) -> Self {
        let db = db_root(ROOT);
        let sql = "INSERT INTO local_identity
                       (id, device_id, signing_secret_wrapped, cert_blob, created_at_ms)
                   VALUES (1, ?, x'00', x'00', 0)";
        let id = e.keychain.device_id();
        db.conn().execute(sql, [&id[..]]).unwrap();
        Self { e, db }
    }

    pub(in crate::engine::tests) fn id(&self) -> [u8; 16] {
        self.e.keychain.device_id()
    }

    /// Whether this device treats Stream keys as `core-v0.2.0` does, which knows
    /// no `held_by`.
    pub(in crate::engine::tests) fn is_older_build(&self, older: bool) {
        self.e.keychain.play_older_build(self.db.conn(), older);
    }

    /// Every `(stream, epoch)` this device holds a key for.
    pub(in crate::engine::tests) fn held(&mut self) -> Vec<([u8; 16], u32)> {
        self.db.with_tx(Keychain::held_epochs_tx).unwrap()
    }

    pub(in crate::engine::tests) fn revoke(&mut self, target: [u8; 16]) {
        let device_id = EntityRef::new(EntityKind::Device, target);
        let reason = RevokeReason::Lost;
        self.e
            .apply(&mut self.db, Command::RevokeDevice { device_id, reason })
            .unwrap();
    }

    pub(in crate::engine::tests) fn withdraw(
        &mut self,
        target: [u8; 16],
    ) -> crate::commands::Withdrawal {
        let device_id = EntityRef::new(EntityKind::Device, target);
        self.e
            .apply(&mut self.db, Command::WithdrawRevocation { device_id })
            .unwrap()
            .withdrawal
            .unwrap()
    }

    /// Publish this device's certificate again, as a rename does.
    pub(in crate::engine::tests) fn publish_cert(&mut self) {
        let e = &self.e;
        let cert = InnerOp::DeviceCertPublish(e.keychain.cert_blob());
        self.db
            .with_tx(|tx| e.emit_control_op(tx, &cert, T0, None))
            .unwrap();
    }

    pub(in crate::engine::tests) fn write(&mut self, title: &str) -> EntityRef {
        new_task(&self.e, &mut self.db, title)
    }

    pub(in crate::engine::tests) fn reads(&self, task: EntityRef) -> bool {
        self.db
            .conn()
            .query_row(
                "SELECT count(*) FROM tasks WHERE id = ?",
                params![&task.bytes()[..]],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
            > 0
    }
}

fn founder() -> Node {
    let clock = Arc::new(FakeClock(PLMutex::new(T0)));
    let mut n = Node::new(engine_random_keys(ROOT, [1; 32], clock));
    n.e.ensure_base_epochs(&mut n.db).unwrap();
    n.e.publish_device_cert(&mut n.db).unwrap();
    n
}

/// A device `sponsor` admits by pairing: it holds neither identity secret and
/// takes every Stream key `sponsor` holds. Its certificate is the first op in its
/// log, and reaches the others when [`settle`] delivers it.
pub(in crate::engine::tests) fn joiner(sponsor: &mut Node, seed: u8) -> Node {
    let keychain = Arc::new(Keychain::for_test_paired(
        VaultRootKey::from_bytes(ROOT),
        [seed; 32],
    ));
    let clock = Arc::new(FakeClock(PLMutex::new(T0)));
    let mut n = Node::new(Engine::from_clock(clock, seeded_rng(), keychain));
    let bounds = crate::engine::read_bounds_for_pairing(sponsor.db.conn()).unwrap();
    let (keys, said) = sponsor.e.pairing_stream_keys(&mut sponsor.db).unwrap();
    for (stream, epochs) in &keys {
        for (epoch, key) in epochs {
            let source = crate::keychain::granted_source(Some(&said), stream, *epoch);
            absorb_from(&mut n, stream, *epoch, &StreamKey::from_bytes(*key), source);
        }
    }
    let identity = sponsor.e.keychain.identity_id();
    n.db.with_tx(|tx| {
        crate::engine::adopt_sponsor_read_bounds(tx, &bounds, T0)?;
        Keychain::record_granted_statements(tx, &keys, &said, &identity)
    })
    .unwrap();
    n.e.publish_device_cert(&mut n.db).unwrap();
    trust(&n.e, &mut n.db, &sponsor.e);
    n
}

pub(in crate::engine::tests) fn absorb(
    n: &mut Node,
    stream: &[u8; 16],
    epoch: u32,
    key: &StreamKey,
) {
    absorb_from(n, stream, epoch, key, KeySource::Pairing);
}

fn absorb_from(n: &mut Node, stream: &[u8; 16], epoch: u32, key: &StreamKey, source: KeySource) {
    let (kc, rng) = (&n.e.keychain, n.e.rng.as_ref());
    n.db.with_tx(|tx| kc.absorb_stream_key(tx, stream, epoch, key, source, rng, T0))
        .unwrap();
}

/// An account of a founder and `n - 1` paired devices, in the order they
/// joined, that know each other and advertise every feature.
pub(in crate::engine::tests) fn account(n: u8) -> Vec<Node> {
    let mut nodes = vec![founder()];
    for seed in 2..=n {
        let j = joiner(&mut nodes[0], seed);
        nodes.push(j);
    }
    for node in &mut nodes {
        node.e.advertise_features(&mut node.db).unwrap();
    }
    settle(&mut nodes);
    nodes
}

pub(in crate::engine::tests) fn two(
    nodes: &mut [Node],
    i: usize,
    j: usize,
) -> (&mut Node, &mut Node) {
    if i < j {
        let (a, b) = nodes.split_at_mut(j);
        (&mut a[i], &mut b[0])
    } else {
        let (a, b) = nodes.split_at_mut(i);
        (&mut b[0], &mut a[j])
    }
}

/// Deliver everything every device wrote to every other, until a round
/// writes nothing new.
pub(in crate::engine::tests) fn settle(nodes: &mut [Node]) {
    settle_with(nodes, true);
}

/// [`settle`], refusing nothing where `strict` ([`deliver`]).
pub(in crate::engine::tests) fn settle_with(nodes: &mut [Node], strict: bool) {
    for _ in 0..8 {
        let before: i64 = nodes.iter().map(|n| op_count(&n.db)).sum();
        for i in 0..nodes.len() {
            for j in 0..nodes.len() {
                if i != j {
                    let (to, from) = two(nodes, i, j);
                    deliver(&from.e, &from.db, &to.e, &mut to.db, strict);
                }
            }
        }
        if nodes.iter().map(|n| op_count(&n.db)).sum::<i64>() == before {
            return;
        }
    }
    panic!("the account never settled");
}
