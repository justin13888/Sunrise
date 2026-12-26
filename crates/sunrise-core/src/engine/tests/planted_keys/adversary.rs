//! The whole boundary at once, against random steps: who can read, who can be
//! made to write under a key a revoked device holds, and what that costs.
//!
//! A revokes B, then R, then takes B back. C revokes Q somewhere in between,
//! often before it has heard of R. All the while every device writes, any op
//! reaches any device in any order and any number of times, and R plants keys
//! of its own choosing at epochs of its own choosing, says whatever it likes
//! about who holds them and who holds the account's, and does so with devices
//! that have heard of its revocation and with devices that have not. B may run
//! `core-v0.2.0`.
//!
//! # What is asserted of whom
//!
//! No step is left out. Two things are not asserted, because they do not hold
//! (ADR-0041 §Decision 4):
//!
//! - **A device that has not heard of a revocation is not bounded by it.** Each
//!   write is held to the revocations its writer knew.
//! - **An older B** keeps the older rule, so its writes are held to this only
//!   once a newer device has written above what it had. And R can push a device
//!   that has not heard further ahead than an older B follows, or push an older
//!   B by steps it does not tell the others of. Where that happened
//!   ([`Run::is_b_apart`]) nothing is asserted of what B reads.

use super::unheard::holds;
use super::*;
use crate::WithdrawalOutcome;
use proptest::prelude::*;
use std::collections::BTreeMap;

const C: usize = 4;
const Q: usize = 5;
/// The devices no revocation is ever of.
const STAYED: [usize; 3] = [FOUNDER, A, C];
/// The devices that are members at the end.
const MEMBERS: [usize; 4] = [FOUNDER, A, C, B];
/// The devices that are not.
const CUT: [usize; 2] = [R, Q];
const STREAMS: [[u8; 16]; 2] = [PRIVATE_DOMAIN_BYTES, META_STREAM];

#[derive(Debug, Clone)]
enum Step {
    /// One op `from` holds, whoever wrote it, reaches `to`.
    One {
        from: usize,
        to: usize,
        op: prop::sample::Index,
    },
    /// Everything `from` wrote reaches `to`, in order.
    All { from: usize, to: usize },
    /// `who` writes a task.
    Write { who: usize },
    /// R plants a key with `to`.
    Plant {
        to: usize,
        meta: bool,
        at: At,
        /// Its id sorts below the live key's.
        ground: bool,
        names: Names,
        /// Sealed under the last vault-meta key R planted with `to`, so that
        /// the others cannot read of it.
        hidden: bool,
    },
    /// R tells `to` that `about` was sent the key `to` writes under, or one it
    /// made up.
    Claim {
        to: usize,
        about: usize,
        meta: bool,
        live: bool,
    },
}

/// Whom R says holds its key too. It delivers the key itself, so its own name
/// is on it whatever it says.
#[derive(Debug, Clone, Copy)]
enum Names {
    Nobody,
    /// Every device of the account but R.
    TheOthers,
    /// As many ids nobody has as an envelope may name, then the others.
    AFlood,
}

/// Where R plants, against the target's live epoch.
#[derive(Debug, Clone, Copy)]
enum At {
    Zero,
    Below,
    Live,
    Above(u32),
    /// Further than one step may be.
    Beyond,
    Max,
}

fn step() -> impl Strategy<Value = Step> {
    let device = || 0usize..6;
    let at = prop_oneof![
        1 => Just(At::Zero),
        2 => Just(At::Below),
        4 => Just(At::Live),
        4 => (1..=MAX_EPOCH_LEAP).prop_map(At::Above),
        1 => Just(At::Beyond),
        1 => Just(At::Max),
    ];
    let names = prop_oneof![
        Just(Names::Nobody),
        Just(Names::TheOthers),
        Just(Names::AFlood),
    ];
    prop_oneof![
        5 => (device(), device(), any::<prop::sample::Index>())
            .prop_map(|(from, to, op)| Step::One { from, to, op }),
        2 => (device(), device()).prop_map(|(from, to)| Step::All { from, to }),
        2 => device().prop_map(|who| Step::Write { who }),
        3 => (device(), any::<bool>(), at, any::<bool>(), names, any::<bool>())
            .prop_map(|(to, meta, at, ground, names, hidden)| {
                Step::Plant { to, meta, at, ground, names, hidden }
            }),
        2 => (device(), device(), any::<bool>(), any::<bool>())
            .prop_map(|(to, about, meta, live)| Step::Claim { to, about, meta, live }),
    ]
}

/// A write of an honest device that had heard of a revocation.
struct Aware {
    task: EntityRef,
    /// What the task was sealed under, and what a write to the vault-meta
    /// stream would have been.
    keys: [([u8; 16], u32, StreamKey); 2],
    /// The devices it knew to be cut off, B among them while it was.
    cut: Vec<usize>,
}

struct Run {
    n: Vec<Node>,
    older_b: bool,
    planted: BTreeSet<[u8; 8]>,
    /// The last vault-meta key R planted with each device.
    under: BTreeMap<usize, (u32, StreamKey)>,
    aware: Vec<Aware>,
    /// Each write of an honest device, and which.
    honest: Vec<(EntityRef, usize)>,
}

impl Run {
    fn knows_is_cut(&self, who: usize, target: usize) -> bool {
        let target = self.n[target].id();
        let n = &self.n[who];
        n.e.is_read_bounded(n.db.conn(), &target).unwrap()
    }

    /// Whether `who` keeps the older rule.
    fn is_older(&self, who: usize) -> bool {
        who == B && self.older_b
    }

    fn write(&mut self, who: usize, honest: bool) {
        // Read first, because this is the key the write below takes.
        let keys = STREAMS.map(|stream| {
            let (epoch, key) = writes_under(&mut self.n[who], stream);
            (stream, epoch, key)
        });
        let task = self.n[who].write("a task");
        if !honest {
            return;
        }
        self.honest.push((task, who));
        if self.knows_is_cut(who, R) {
            for (_, _, key) in &keys {
                assert!(
                    !self.planted.contains(&stream_key_id(key)),
                    "device {who} knows R is cut off and writes under R's key"
                );
            }
        }
        if self.is_older(who) {
            return;
        }
        let cut: Vec<usize> = [B, R, Q]
            .into_iter()
            .filter(|&target| self.knows_is_cut(who, target))
            .collect();
        self.aware.push(Aware { task, keys, cut });
    }

    /// Every write so far whose writer knew `target` was cut off is closed to
    /// it.
    fn assert_closed_to(&self, target: usize) {
        for w in self.aware.iter().filter(|w| w.cut.contains(&target)) {
            for (stream, epoch, key) in &w.keys {
                assert!(
                    !self.n[target]
                        .e
                        .keychain
                        .stream_keys_at(stream, *epoch)
                        .contains(key),
                    "device {target} holds the key of a write made knowing it was cut, epoch {epoch}"
                );
            }
            assert!(!self.n[target].reads(w.task));
        }
    }

    /// Whether an older B and the others are at epochs further apart than one
    /// step: it refuses theirs, or they do not count its own.
    fn is_b_apart(&mut self) -> bool {
        self.older_b
            && STREAMS.into_iter().any(|stream| {
                let own = writes_under(&mut self.n[B], stream).0;
                let theirs = writes_under(&mut self.n[FOUNDER], stream);
                own.abs_diff(theirs.0) > MAX_EPOCH_LEAP || !holds(&self.n[B], stream, &theirs)
            })
    }

    fn highest(&mut self, who: usize, stream: [u8; 16]) -> u32 {
        let Node { e, db } = &mut self.n[who];
        db.with_tx(|tx| e.keychain.max_epoch_tx(tx, &stream))
            .unwrap()
            .unwrap_or(1)
    }

    /// The epoch of `stream` that counts at `who`, and whether it could be
    /// written under without a mint.
    fn live(&mut self, who: usize, stream: [u8; 16]) -> (Option<u32>, bool) {
        let Node { e, db } = &mut self.n[who];
        db.with_tx(|tx| {
            Ok((
                e.keychain.counted_epoch_tx(tx, &stream)?,
                e.keychain.current_epoch_tx(tx, &stream)?.is_some(),
            ))
        })
        .unwrap()
    }

    /// Run `send`, which has R send `to` something. It costs `to` no epoch where
    /// `to` knows R is cut off.
    fn sent_by_r(&mut self, to: usize, stream: [u8; 16], send: impl FnOnce(&mut Node, &mut Node)) {
        let before = self.live(to, stream);
        let (r, target) = two(&mut self.n, R, to);
        send(r, target);
        let after = self.live(to, stream);
        if self.knows_is_cut(to, R) && !self.is_older(to) && before.0 == after.0 {
            assert_eq!(before.1, after.1, "R made device {to} mint");
        }
    }

    fn claim(&mut self, to: usize, about: usize, meta: bool, live: bool) {
        if to == R {
            return;
        }
        let stream = STREAMS[usize::from(meta)];
        let (epoch, mut key) = writes_under(&mut self.n[to], stream);
        if !live {
            key = StreamKey::from_bytes([0xEE; 32]);
        }
        let about = self.n[about].id();
        self.sent_by_r(to, stream, |r, to| {
            claim(r, to, (stream, epoch), &key, about);
        });
    }

    fn plant(
        &mut self,
        to: usize,
        (meta, hidden): (bool, bool),
        at: At,
        ground: bool,
        names: Names,
    ) {
        let stream = if meta {
            META_STREAM
        } else {
            PRIVATE_DOMAIN_BYTES
        };
        if to == R {
            return;
        }
        let held = self.highest(to, stream);
        let epoch = match at {
            At::Zero => 0,
            At::Below => held.saturating_sub(1),
            At::Live => held,
            At::Above(by) => held.saturating_add(by),
            At::Beyond => held.saturating_add(MAX_EPOCH_LEAP + 1),
            At::Max => u32::MAX,
        };
        let n = u8::try_from(self.planted.len() % 200).unwrap();
        let mut key = StreamKey::from_bytes([n; 32]);
        if ground {
            if let Some(honest) = self.n[to].e.keychain.stream_keys_at(&stream, epoch).first() {
                key = ground_below(honest, n);
            }
        }
        self.planted.insert(stream_key_id(&key));
        let mut held_by = match names {
            Names::AFlood => holders::made_up(64),
            Names::Nobody | Names::TheOthers => Vec::new(),
        };
        if !matches!(names, Names::Nobody) {
            held_by.extend([FOUNDER, A, C, B, Q].iter().map(|&i| KeyHolder {
                device_id: self.n[i].id(),
            }));
        }
        let under = self.under.get(&to).filter(|_| hidden).cloned();
        self.sent_by_r(to, stream, |r, to| match under {
            Some(under) => plant_under(r, to, (stream, epoch), &key, held_by, &under),
            None => plant_naming(r, to, (stream, epoch), &key, held_by),
        });
        let planted = (epoch, key);
        if meta && holds(&self.n[to], stream, &planted) {
            self.under.insert(to, planted);
        }
    }

    /// No device records a holder it has seen no certificate of, where one is
    /// only listed.
    fn assert_holders_are_devices(&self) {
        for n in &self.n {
            let strangers: i64 =
                n.db.conn()
                    .query_row(
                        "SELECT count(*) FROM stream_key_holders
                         WHERE holder_device_id NOT IN (SELECT device_id FROM devices)
                           AND holder_device_id != ?",
                        params![&n.id()[..]],
                        |r| r.get(0),
                    )
                    .unwrap();
            assert_eq!(strangers, 0);
        }
    }

    /// Run `steps`. A write of a device in `honest` is one the assertions are
    /// about.
    fn play(&mut self, steps: &[Step], honest: &[usize]) {
        for s in steps {
            match s {
                Step::One { from, to, op } => {
                    let envs = all_envs(&self.n[*from].db);
                    let to = &mut self.n[*to];
                    // A refused op is an adversary's or an early one, and the
                    // last round delivers everything again.
                    let _ =
                        to.e.apply_remote_all(&mut to.db, &envs[op.index(envs.len())]);
                }
                Step::All { from, to } if from != to => {
                    let (to, from) = two(&mut self.n, *to, *from);
                    deliver(&from.e, &from.db, &to.e, &mut to.db, false);
                }
                Step::All { .. } => {}
                Step::Write { who } => self.write(*who, honest.contains(who)),
                Step::Plant {
                    to,
                    meta,
                    at,
                    ground,
                    names,
                    hidden,
                } => self.plant(*to, (*meta, *hidden), *at, *ground, *names),
                Step::Claim {
                    to,
                    about,
                    meta,
                    live,
                } => self.claim(*to, *about, *meta, *live),
            }
        }
    }
}

/// R tells `to` it sealed `key` to `about`. Nobody but `about` could tell that
/// the ciphertext opens to nothing.
fn claim(
    r: &mut Node,
    to: &mut Node,
    (stream_id, epoch): ([u8; 16], u32),
    key: &StreamKey,
    about: [u8; 16],
) {
    let genesis = r.e.keychain.stream_keys_at(&META_STREAM, 1)[0].clone();
    let op = InnerOp::KeyEnvelope(KeyEnvelopePayload {
        stream_id,
        epoch,
        recipient: Recipient::Device(about),
        key_id: stream_key_id(key),
        hpke_ciphertext: vec![0; 80],
        held_by: Vec::new(),
    });
    let e = &r.e;
    r.db.with_tx(|tx| e.emit_control_op(tx, &op, T0, Some(&(1, genesis))))
        .unwrap();
    let env = last_meta_op(r);
    let _ = to.e.apply_remote_all(&mut to.db, &env);
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    proptest::collection::vec(step(), 0..16)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: sunrise_test_seed::proptest_cases(24),
        rng_seed: sunrise_test_seed::proptest_rng_seed(),
        failure_persistence: Some(Box::new(
            proptest::test_runner::FileFailurePersistence::Direct(
                "proptest-regressions/tests/planted_keys.txt",
            ),
        )),
        ..ProptestConfig::default()
    })]

    /// - No device opens anything written by a device that knew it was cut off,
    ///   nor holds the key of it.
    /// - No honest device that knows of R writes under a key R chose, and
    ///   nothing R sends it makes it mint.
    /// - The devices that stayed read whatever any of them wrote.
    /// - The members end on one epoch after at most one mint each, and stay.
    /// - B, taken back, reads everything A does.
    #[test]
    fn a_revoked_device_learns_nothing_and_a_reinstated_one_reads_everything(
        b_out in steps(),
        r_out in steps(),
        q_out in steps(),
        b_back in steps(),
        after in steps(),
        older_b in any::<bool>(),
        q_first in any::<bool>(),
    ) {
        begin_case();
        let mut run = Run {
            n: account(6),
            older_b,
            planted: BTreeSet::new(),
            under: BTreeMap::new(),
            aware: Vec::new(),
            honest: Vec::new(),
        };
        let (b, r, q) = (run.n[B].id(), run.n[R].id(), run.n[Q].id());
        run.n[B].is_older_build(older_b);

        run.n[A].revoke(b);
        run.play(&b_out, &STAYED);
        let revoke = [(A, r), (C, q)];
        let (first, second) = if q_first { (1, 0) } else { (0, 1) };
        run.n[revoke[first].0].revoke(revoke[first].1);
        run.play(&r_out, &STAYED);
        run.n[revoke[second].0].revoke(revoke[second].1);
        run.play(&q_out, &STAYED);
        run.assert_closed_to(B);
        prop_assert_eq!(run.n[A].withdraw(b).outcome, WithdrawalOutcome::Reinstated);
        run.play(&b_back, &STAYED);
        run.play(&after, &MEMBERS);
        settle_with(&mut run.n, false);
        // ADR-0056 §4: an epoch a third device minted before it heard of the
        // withdrawal reaches B when the withdrawal is repeated.
        run.n[A].withdraw(b);
        settle_with(&mut run.n, false);

        for who in MEMBERS {
            prop_assert!(CUT.iter().all(|&target| run.knows_is_cut(who, target)));
        }
        // Everybody writes at once, then once more in turn.
        let before = MEMBERS.map(|who| unheard::minted(&run.n[who]));
        for who in STAYED {
            run.write(who, true);
        }
        settle_with(&mut run.n, false);
        let apart = run.is_b_apart();
        let members = if apart { &MEMBERS[..3] } else { &MEMBERS[..] };
        run.write(B, !apart);
        settle_with(&mut run.n, false);
        let settled = MEMBERS.map(|who| unheard::minted(&run.n[who]));
        for (before, settled) in before.iter().zip(settled) {
            prop_assert!(settled <= before + 2, "one mint for each Stream at most");
        }
        for &who in members {
            run.write(who, true);
            settle_with(&mut run.n, false);
            for stream in STREAMS {
                let live = writes_under(&mut run.n[who], stream);
                for i in members {
                    prop_assert!(holds(&run.n[*i], stream, &live));
                }
                for i in CUT {
                    prop_assert!(!holds(&run.n[i], stream, &live));
                }
            }
        }
        let last = MEMBERS.map(|who| unheard::minted(&run.n[who]));
        prop_assert_eq!(
            &last[..members.len()],
            &settled[..members.len()],
            "the account still rotates"
        );
        for stream in STREAMS {
            let live = writes_under(&mut run.n[FOUNDER], stream);
            for &who in members {
                prop_assert_eq!(&writes_under(&mut run.n[who], stream), &live);
            }
        }

        for target in CUT {
            run.assert_closed_to(target);
        }
        // Whatever its writer knew, and whosever key it took.
        for &(task, by) in &run.honest {
            for who in STAYED {
                prop_assert!(
                    run.is_older(by) || run.n[who].reads(task),
                    "device {who} lacks what {by} wrote"
                );
            }
        }
        if !apart {
            for (task, _) in &run.honest {
                prop_assert!(
                    !run.n[A].reads(*task) || run.n[B].reads(*task),
                    "B lacks a task A reads"
                );
            }
            let Node { e, db } = &mut run.n[A];
            let keys = db
                .with_tx(|tx| Ok(e.keychain.account_stream_keys_tx(tx).unwrap()))
                .unwrap();
            for k in keys {
                let held = run.n[B].e.keychain.stream_keys_at(&k.stream_id, k.epoch);
                prop_assert!(held.contains(&k.key));
            }
        }
        run.assert_holders_are_devices();
    }
}
