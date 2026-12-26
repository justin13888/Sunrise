//! The whole boundary at once, against random steps: who can read and who can
//! be made to write under a key a revoked device holds.
//!
//! A revokes B, then R, then takes B back. In between, every device writes,
//! any op reaches any device in any order and any number of times, and R plants
//! keys of its own choosing at epochs of its own choosing, naming holders of its
//! own choosing or none. B may run a build that ignores the names.
//!
//! # What the schedule leaves out
//!
//! - **A device that has not heard of R's revocation is not bounded by it**
//!   (ADR-0041 §Decision 4, the propagation half). Its writes are checked from
//!   the moment it hears. So that no such device mints an epoch and seals it
//!   to R (#1558), the devices that stayed hear both revocations before the
//!   withdrawal, and R does not tell such a device that B holds its key.
//! - **Only B runs an older build**, and it only receives. One that sends a key
//!   on cannot name its holders (ADR-0041 §Decision 4).
//! - **R's keys climb by less than `MAX_EPOCH_LEAP` in all.** One replica driven
//!   further ahead than that mints an epoch the others refuse (#1559).

use super::*;
use crate::WithdrawalOutcome;
use proptest::prelude::*;

const C: usize = 4;
/// The devices no revocation is ever of.
const STAYED: [usize; 3] = [FOUNDER, A, C];

/// How many keys R plants above the live epoch, at up to [`MAX_CLIMB`] each,
/// and one minted above each of them: under `MAX_EPOCH_LEAP` together.
const MAX_CLIMBS: u32 = 7;
const MAX_CLIMB: u32 = 7;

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
    },
}

/// Whom R says holds its key too. It delivers the key itself, so its own name
/// is on it whatever it says.
#[derive(Debug, Clone, Copy)]
enum Names {
    Nobody,
    /// Every device of the account but R, B too once the target knows R is cut
    /// off.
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
    Refused,
    Max,
}

fn step() -> impl Strategy<Value = Step> {
    let device = || 0usize..5;
    let at = prop_oneof![
        1 => Just(At::Zero),
        2 => Just(At::Below),
        4 => Just(At::Live),
        4 => (1..=MAX_CLIMB).prop_map(At::Above),
        1 => Just(At::Refused),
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
        3 => (device(), any::<bool>(), at, any::<bool>(), names)
            .prop_map(|(to, meta, at, ground, names)| Step::Plant { to, meta, at, ground, names }),
    ]
}

/// A write of an honest device that had heard R was cut off.
struct Aware {
    task: EntityRef,
    epoch: u32,
    key: StreamKey,
    /// It also held the epoch the revocation minted, so R's older keys are
    /// behind it.
    rotated: bool,
}

struct Run {
    n: Vec<Node>,
    planted: BTreeSet<[u8; 8]>,
    climbs: u32,
    /// The key the revocation of R minted for the private domain.
    cut: Option<(u32, StreamKey)>,
    aware: Vec<Aware>,
    honest: Vec<EntityRef>,
}

impl Run {
    fn knows_r_is_cut(&self, who: usize) -> bool {
        let r = self.n[R].id();
        let n = &self.n[who];
        n.e.is_read_bounded(n.db.conn(), &r).unwrap()
    }

    fn write(&mut self, who: usize, honest: bool) {
        // Read first, because this is the key the write below takes.
        let (epoch, key) = writes_under(&mut self.n[who], PRIVATE_DOMAIN_BYTES);
        let task = self.n[who].write("a task");
        if !honest {
            return;
        }
        self.honest.push(task);
        if !self.knows_r_is_cut(who) {
            return;
        }
        let rotated = self.cut.as_ref().is_some_and(|(at, cut)| {
            let held = self.n[who]
                .e
                .keychain
                .stream_keys_at(&PRIVATE_DOMAIN_BYTES, *at);
            held.contains(cut)
        });
        let meta = writes_under(&mut self.n[who], META_STREAM).1;
        for k in [&key, &meta] {
            assert!(
                !self.planted.contains(&stream_key_id(k)),
                "device {who} knows R is cut off and writes under R's key"
            );
        }
        self.aware.push(Aware {
            task,
            epoch,
            key,
            rotated,
        });
    }

    fn plant(&mut self, to: usize, meta: bool, at: At, ground: bool, names: Names) {
        let stream = if meta {
            META_STREAM
        } else {
            PRIVATE_DOMAIN_BYTES
        };
        if to == R {
            return;
        }
        let Node { e, db } = &mut self.n[to];
        let held = db
            .with_tx(|tx| e.keychain.max_epoch_tx(tx, &stream))
            .unwrap()
            .unwrap_or(1);
        let epoch = match at {
            At::Zero => 0,
            At::Below => held.saturating_sub(1),
            At::Live => held,
            At::Above(by) if self.climbs < MAX_CLIMBS => {
                self.climbs += 1;
                held + by
            }
            At::Above(_) => return,
            At::Refused => held + MAX_EPOCH_LEAP + 1,
            At::Max => u32::MAX,
        };
        let n = u8::try_from(self.planted.len() % 200).unwrap();
        let mut key = StreamKey::from_bytes([n; 32]);
        if ground {
            if let Some(honest) = e.keychain.stream_keys_at(&stream, epoch).first() {
                key = ground_below(honest, n);
            }
        }
        self.planted.insert(stream_key_id(&key));
        let mut held_by = match names {
            Names::AFlood => holders::made_up(64),
            Names::Nobody | Names::TheOthers => Vec::new(),
        };
        if !matches!(names, Names::Nobody) {
            // Naming B, whom the target may bound, makes it mint. Before it
            // hears of R that hands R the epoch (#1558).
            let others = [FOUNDER, A, C, B];
            let count = if self.knows_r_is_cut(to) { 4 } else { 3 };
            held_by.extend(others[..count].iter().map(|&i| KeyHolder {
                device_id: self.n[i].id(),
            }));
        }
        let (r, to) = two(&mut self.n, R, to);
        plant_naming(r, to, (stream, epoch), &key, held_by);
    }

    /// No device records a holder it has seen no certificate of, so a key has at
    /// most one row for each device.
    fn assert_holders_are_devices(&self) {
        for n in &self.n {
            let strangers: i64 =
                n.db.conn()
                    .query_row(
                        "SELECT count(*) FROM stream_key_senders
                         WHERE sender_device_id NOT IN (SELECT device_id FROM devices)
                           AND sender_device_id != ?",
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
                } => self.plant(*to, *meta, *at, *ground, *names),
            }
        }
    }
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

    /// - R opens nothing an honest device wrote after its removal.
    /// - No honest device writes under a key R knows.
    /// - B, taken back, reads everything A does.
    /// - Nobody records a holder that is not a device.
    /// - All of it holds where B ignores `held_by`.
    #[test]
    fn a_revoked_device_learns_nothing_and_a_reinstated_one_reads_everything(
        b_out in steps(),
        r_out in steps(),
        b_back in steps(),
        after in steps(),
        older in any::<bool>(),
    ) {
        begin_case();
        let mut run = Run {
            n: account(5),
            planted: BTreeSet::new(),
            climbs: 0,
            cut: None,
            aware: Vec::new(),
            honest: Vec::new(),
        };
        let (b, r) = (run.n[B].id(), run.n[R].id());
        run.n[B].is_older_build(older);

        run.n[A].revoke(b);
        run.play(&b_out, &STAYED);
        run.n[A].revoke(r);
        run.cut = Some(writes_under(&mut run.n[A], PRIVATE_DOMAIN_BYTES));
        run.play(&r_out, &STAYED);
        for to in [FOUNDER, C] {
            let (a, to) = two(&mut run.n, A, to);
            deliver(&a.e, &a.db, &to.e, &mut to.db, false);
        }
        run.play(&b_back, &STAYED);
        prop_assert_eq!(run.n[A].withdraw(b).outcome, WithdrawalOutcome::Reinstated);
        run.play(&after, &[FOUNDER, A, B, C]);
        settle_with(&mut run.n, false);
        // ADR-0056 §4: an epoch a third device minted before it heard of the
        // withdrawal reaches B when the withdrawal is repeated.
        run.n[A].withdraw(b);
        settle_with(&mut run.n, false);

        for who in [FOUNDER, A, B, C] {
            prop_assert!(run.knows_r_is_cut(who));
            run.write(who, true);
        }
        settle_with(&mut run.n, false);

        for w in &run.aware {
            let known = run.n[R].e.keychain.stream_keys_at(&PRIVATE_DOMAIN_BYTES, w.epoch);
            prop_assert!(
                !w.rotated || (!known.contains(&w.key) && !run.n[R].reads(w.task)),
                "R opens a task sealed at epoch {}", w.epoch
            );
        }
        let last = &run.aware[run.aware.len() - 4..];
        for w in last {
            prop_assert!(w.rotated, "every device ends past the epoch R was cut at");
            for who in [FOUNDER, A, B, C] {
                prop_assert!(run.n[who].reads(w.task), "device {} reads it", who);
            }
        }
        for task in &run.honest {
            prop_assert!(
                !run.n[A].reads(*task) || run.n[B].reads(*task),
                "B lacks a task A reads"
            );
        }
        // Every key A would write under. The others it holds are R's, which B
        // needs only for what the loop above checks.
        let Node { e, db } = &mut run.n[A];
        let sound = db.with_tx(|tx| Ok(e.keychain.writable_stream_keys_tx(tx).unwrap())).unwrap();
        for k in sound {
            let held = run.n[B].e.keychain.stream_keys_at(&k.stream_id, k.epoch);
            prop_assert!(held.contains(&k.key));
        }
        run.assert_holders_are_devices();
    }
}
