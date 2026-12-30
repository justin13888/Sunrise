//! The whole boundary at once, against random steps: who can read, who can be
//! made to write under a key a revoked device holds, and what that costs.
//!
//! A revokes B, then R, then takes B back. C revokes Q somewhere in between,
//! often before it has heard of R. All the while every device writes, any op
//! reaches any device in any order and any number of times, and R plants keys
//! of its own choosing at epochs of its own choosing, says whatever it likes
//! about who holds them and who holds the account's, and does so with devices
//! that have heard of its revocation and with devices that have not. Any device
//! may publish its certificate again, which has whoever receives it pass on what
//! keys it holds. B may run `core-v0.2.0`, which passes on R's keys as its own.
//!
//! Now and then a device mints for the Streams it could not write to, as one does
//! that has gone a week without a write.
//!
//! # What is asserted of whom
//!
//! No step is left out and no order of the ops is. Some things are not asserted,
//! because they do not hold (ADR-0041 §Decision 4). Each is marked
//! `Narrowed` where it is left out, with the reason and the test in `limits` that
//! shows it. Besides those:
//!
//! - **A device that has not heard of a revocation is not bounded by it.** Each
//!   write is held to the revocations its writer knew.
//! - **An older B** keeps the older rule, so its writes are held to this only
//!   once a newer device has written above what it had. And it can end apart from
//!   the others for good. Only where the run saw why ([`Run::is_b_apart`]) is
//!   nothing asserted of what B reads.

use super::unheard::holds;
use super::*;
use crate::engine::planted::{written_under, Author};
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
    /// `who` mints for the Streams it could not write to, long after their keys
    /// arrived and with nobody heard from since.
    Rest { who: usize },
    /// `who` publishes its certificate again, as a rename does, and it reaches
    /// `to`, which seals `who` what it may lack.
    Publish { who: usize, to: usize },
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

/// Whom R says holds its key too. It is known to hold the key itself, whatever
/// it says.
#[derive(Debug, Clone, Copy)]
enum Names {
    Nobody,
    /// Every device of the account, itself first: that says it made the key.
    TheOthers,
    /// The same, but it says that the founder made the key.
    TheOthersByTheFounder,
    /// As many ids nobody has as an envelope may name, then every device.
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
        Just(Names::TheOthersByTheFounder),
        Just(Names::AFlood),
    ];
    prop_oneof![
        5 => (device(), device(), any::<prop::sample::Index>())
            .prop_map(|(from, to, op)| Step::One { from, to, op }),
        2 => (device(), device()).prop_map(|(from, to)| Step::All { from, to }),
        2 => device().prop_map(|who| Step::Write { who }),
        1 => device().prop_map(|who| Step::Rest { who }),
        2 => (device(), device()).prop_map(|(who, to)| Step::Publish { who, to }),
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
    keys: Vec<([u8; 16], u32, StreamKey)>,
    /// The devices it knew to be cut off, B among them while it was.
    cut: Vec<usize>,
    /// Which of `cut` R may have given a key of `keys` without a word to the writer.
    unsaid: Vec<([u8; 8], usize)>,
}

struct Run {
    n: Vec<Node>,
    older_b: bool,
    /// One author's ops after another's, whatever they were written in answer to.
    reorders: bool,
    planted: BTreeSet<[u8; 8]>,
    /// The last vault-meta key R planted with each device.
    under: BTreeMap<usize, (u32, StreamKey)>,
    aware: Vec<Aware>,
    /// Each write of an honest device, and which.
    honest: Vec<(EntityRef, usize)>,
    /// Who made each key, and the devices it knew to be cut off then.
    made: BTreeMap<[u8; 8], (usize, Vec<usize>)>,
    /// A key, and a device it was minted to be kept from, where an older B is why
    /// the key reached somebody that had not heard of that and was not told.
    early: BTreeSet<([u8; 8], usize)>,
    /// Who sealed each key R planted to each device that holds it, as of when it came.
    given: BTreeMap<([u8; 8], usize), BTreeSet<[u8; 16]>>,
    /// The last row of `stream_keys` seen at each device.
    seen: Vec<i64>,
}

/// Who revokes `target`.
const fn revoker(target: usize) -> usize {
    if target == Q {
        C
    } else {
        A
    }
}

impl Run {
    /// Six devices, none of which has done anything yet.
    fn new(older_b: bool, reorders: bool) -> Self {
        let mut run = Self {
            n: account(6),
            older_b,
            reorders,
            planted: BTreeSet::new(),
            under: BTreeMap::new(),
            aware: Vec::new(),
            honest: Vec::new(),
            made: BTreeMap::new(),
            early: BTreeSet::new(),
            given: BTreeMap::new(),
            seen: vec![0; 6],
        };
        for who in 0..run.n.len() {
            run.note_keys(who);
        }
        run
    }

    fn knows_is_cut(&self, who: usize, target: usize) -> bool {
        let target = self.n[target].id();
        let n = &self.n[who];
        n.e.is_read_bounded(n.db.conn(), &target).unwrap()
    }

    /// Whether `who` keeps the older rule.
    fn is_older(&self, who: usize) -> bool {
        who == B && self.older_b
    }

    fn knows_are_cut(&self, who: usize) -> Vec<usize> {
        let cut = [B, R, Q].into_iter();
        cut.filter(|&t| self.knows_is_cut(who, t)).collect()
    }

    /// Look at the keys that are new at `who`. Called after every op and every
    /// command, because what a device knows as a key comes is what counts.
    fn note_keys(&mut self, who: usize) {
        let new: Vec<(i64, [u8; 8], bool)> = {
            let sql = "SELECT rowid, key_id, source = 'local' FROM stream_keys WHERE rowid > ?";
            let mut stmt = self.n[who].db.conn().prepare(sql).unwrap();
            let rows = stmt.query_map([self.seen[who]], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)));
            rows.unwrap().collect::<rusqlite::Result<_>>().unwrap()
        };
        for (row, key, local) in new {
            self.seen[who] = self.seen[who].max(row);
            if local {
                let cut = self.knows_are_cut(who);
                self.made.entry(key).or_insert((who, cut));
                continue;
            }
            if self.planted.contains(&key) {
                self.given.insert((key, who), self.senders(who, key));
            }
            let Some((maker, cut)) = self.made.get(&key) else {
                continue;
            };
            // One sealed straight to the device it was minted against is no such key.
            for &target in cut.iter().filter(|target| **target != who) {
                // Where the maker revoked the device itself, its log has a hole
                // here, and only `core-v0.2.0` does not look. Nor does that build
                // say or read what a key comes after, and it passes one on without.
                let hole = *maker == revoker(target);
                let can_tell = !self.is_older(who)
                    && (!self.older_b || hole || self.was_told(who, key, target));
                if !can_tell && !self.knows_is_cut(who, target) {
                    self.early.insert((key, target));
                }
            }
        }
    }

    /// The devices that have sealed `key` to `who`, which each names itself for.
    fn senders(&self, who: usize, key: [u8; 8]) -> BTreeSet<[u8; 16]> {
        let sql = "SELECT named_by FROM stream_key_holders
                   WHERE key_id = ? AND holder_device_id = named_by";
        let mut stmt = self.n[who].db.conn().prepare(sql).unwrap();
        let ids = stmt.query_map([&key[..]], |r| r.get(0)).unwrap();
        ids.collect::<rusqlite::Result<_>>().unwrap()
    }

    /// Whether an envelope that reached `who` says that `key` comes after a
    /// revocation of `target`.
    fn was_told(&self, who: usize, key: [u8; 8], target: usize) -> bool {
        let sql = "SELECT EXISTS (SELECT 1 FROM stream_key_revocations
                                  WHERE key_id = ? AND device_id = ?)";
        let about = params![&key[..], &self.n[target].id()[..]];
        let conn = self.n[who].db.conn();
        conn.query_row(sql, about, |r| r.get(0)).unwrap()
    }

    /// `to` is sent `env`. A refused op is an adversary's or an early one, and
    /// the last round delivers everything again.
    fn give(&mut self, to: usize, env: &[u8]) {
        let node = &mut self.n[to];
        let _ = node.e.apply_remote_all(&mut node.db, env);
        self.note_keys(to);
    }

    /// Give `to` those of `envs` it lacks.
    fn give_all(&mut self, to: usize, envs: &[Vec<u8>]) {
        let held: BTreeSet<Vec<u8>> = arrived(&self.n[to].db).into_iter().collect();
        for env in envs.iter().filter(|env| !held.contains(*env)) {
            self.give(to, env);
        }
    }

    /// Deliver everything to everybody, until a round brings nothing new: in the
    /// order it came to whoever passes it on, or one author after another.
    fn settle(&mut self) {
        for _ in 0..8 {
            let count = |n: &[Node]| -> i64 { n.iter().map(|n| op_count(&n.db)).sum() };
            let before = count(&self.n);
            for to in 0..self.n.len() {
                for from in 0..self.n.len() {
                    if from != to {
                        let from = &self.n[from];
                        let envs = if self.reorders {
                            own_ops(from)
                        } else {
                            arrived(&from.db)
                        };
                        self.give_all(to, &envs);
                    }
                }
            }
            if count(&self.n) == before {
                return;
            }
        }
        panic!("the account never settled");
    }

    /// `who` mints for the Streams it could not write to. Returns how many.
    fn rest(&mut self, who: usize) -> usize {
        const LATER: u64 = T0 + 30 * 86_400_000;
        let Node { e, db } = &mut self.n[who];
        let clock = Arc::clone(&e.clock);
        e.clock = Arc::new(FakeClock(PLMutex::new(LATER)));
        let minted = e.mint_for_resting_streams(db).unwrap();
        e.clock = clock;
        self.note_keys(who);
        minted
    }

    fn write(&mut self, who: usize, honest: bool) {
        // Read first, because this is the key the write below takes.
        let keys = STREAMS.map(|stream| {
            let (epoch, key) = writes_under(&mut self.n[who], stream);
            (stream, epoch, key)
        });
        let task = self.n[who].write("a task");
        self.note_keys(who);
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
        let mut keys = keys.to_vec();
        // Narrowed (1 of 5): what a device that knows it is cut off itself writes
        // *to the vault-meta stream* is not held to be closed to the others it
        // knows are. It may not mint, and stays there on the epoch the others
        // share. On any other Stream it mints like everybody, and that is held.
        // ADR-0041 §Decision 4, "What is left open". Shown by
        // `limits::a_revoked_device_writes_where_another_one_reads`.
        if self.knows_is_cut(who, who) {
            keys.retain(|(stream, ..)| *stream != META_STREAM);
        }
        let mut cut = self.knows_are_cut(who);
        cut.retain(|&target| target != who);
        let unsaid = self.unsaid(who, &keys, &cut);
        self.aware.push(Aware {
            task,
            keys,
            cut,
            unsaid,
        });
    }

    /// The keys of `keys` that R planted and `who` was told the maker of, each with every
    /// device of `cut` that nobody has told `who` holds it. None where `who` knows that R
    /// is cut off. A key nobody named the maker of is not written under at all.
    fn unsaid(
        &self,
        who: usize,
        keys: &[([u8; 16], u32, StreamKey)],
        cut: &[usize],
    ) -> Vec<([u8; 8], usize)> {
        if self.knows_is_cut(who, R) {
            return Vec::new();
        }
        let has_no_word_of = |key: [u8; 8], target: usize| -> bool {
            let sql = "SELECT EXISTS (SELECT 1 FROM stream_key_origins WHERE key_id = ?1)
                          AND NOT EXISTS (SELECT 1 FROM stream_key_holders
                                          WHERE key_id = ?1 AND holder_device_id = ?2)";
            let about = params![&key[..], &self.n[target].id()[..]];
            let conn = self.n[who].db.conn();
            conn.query_row(sql, about, |r| r.get(0)).unwrap()
        };
        let planted = keys.iter().map(|(.., key)| stream_key_id(key));
        planted
            .filter(|key| self.planted.contains(key))
            .flat_map(|key| cut.iter().map(move |&target| (key, target)))
            .filter(|&(key, target)| has_no_word_of(key, target))
            .collect()
    }

    /// Every write so far whose writer knew `target` was cut off is closed to
    /// it.
    ///
    /// Narrowed (4 of 5): but, beside an older B, for a write under a key that
    /// reached B before the revocation it was minted for did, or that B made or
    /// passed on without a word of that. Such a key can be sealed to `target`. An
    /// honest relay does not bring that about, and another one can. Shown by
    /// `limits::an_older_build_passes_an_epoch_on_without_its_revocation`.
    /// Everything else is asserted of such a run too, and without an older B
    /// nothing is left out for this: `early` shows why (#1600).
    ///
    /// Narrowed (5 of 5): but for a write under a key R planted, by a device that has
    /// not heard that R is cut off, and was told who made the key and not that `target`
    /// has it. R can give a key to anybody, at any time, and say nothing. Only where R
    /// alone gave it to `target`: another device that passes it on is held to it. ADR-0041
    /// §Decision 4, "What is left open". Shown by
    /// `limits::a_removed_device_hands_on_a_key_and_does_not_say_so`.
    fn assert_closed_to(&self, target: usize) {
        let r = BTreeSet::from([self.n[R].id()]);
        for w in self.aware.iter().filter(|w| w.cut.contains(&target)) {
            let early = |key| {
                let named = (stream_key_id(key), target);
                self.early.contains(&named)
                    || (w.unsaid.contains(&named) && self.given.get(&named) == Some(&r))
            };
            for (stream, epoch, key) in w.keys.iter().filter(|(.., key)| !early(key)) {
                assert!(
                    !self.n[target]
                        .e
                        .keychain
                        .stream_keys_at(stream, *epoch)
                        .contains(key),
                    "device {target} holds the key of a write made knowing it was cut, epoch {epoch}"
                );
            }
            let mut of_task = w.keys.iter().filter(|k| k.0 == PRIVATE_DOMAIN_BYTES);
            assert!(of_task.any(|(.., key)| early(key)) || !self.n[target].reads(w.task));
        }
    }

    /// Whether an older B and the others have parted for good, which takes one of
    /// two things this run saw happen (ADR-0041 §Beside `core-v0.2.0`):
    ///
    /// - B refused a key of the account's for its epoch. On the vault-meta stream
    ///   that closes every later key to it, of either Stream, because the
    ///   envelopes that carry them are sealed under the one it refused.
    /// - B writes under a key the others do not count or do not hold: R led it
    ///   there by steps it did not tell them of.
    fn is_b_apart(&mut self) -> bool {
        if !self.older_b {
            return false;
        }
        let refused = self.n[B].e.keychain.refused_keys();
        if refused.iter().any(|id| !self.planted.contains(id)) {
            return true;
        }
        STREAMS.into_iter().any(|stream| {
            let own = writes_under(&mut self.n[B], stream);
            let reach = {
                let n = &mut self.n[FOUNDER];
                n.db.with_tx(|tx| Keychain::reach_tx(tx, &stream)).unwrap()
            };
            own.0 > reach || !holds(&self.n[FOUNDER], stream, &own)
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
        self.note_keys(R);
        self.note_keys(to);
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
            Names::TheOthersByTheFounder => vec![KeyHolder {
                device_id: self.n[FOUNDER].id(),
            }],
        };
        if !matches!(names, Names::Nobody) {
            held_by.extend([R, FOUNDER, A, C, B, Q].iter().map(|&i| KeyHolder {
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
                    let log = arrived(&self.n[*from].db);
                    self.give(*to, &log[op.index(log.len())]);
                }
                Step::All { from, to } if from != to => {
                    let envs = arrived(&self.n[*from].db);
                    self.give_all(*to, &envs);
                }
                Step::Write { who } => self.write(*who, honest.contains(who)),
                Step::Rest { who } => {
                    self.rest(*who);
                }
                Step::Publish { who, to } if who != to => {
                    self.n[*who].publish_cert();
                    let cert = last_meta_op(&self.n[*who]);
                    self.give(*to, &cert);
                }
                Step::All { .. } | Step::Publish { .. } => {}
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
        after: Vec::new(),
        identity: None,
    });
    let e = &r.e;
    r.db.with_tx(|tx| e.emit_control_op(tx, &op, T0, Some(&(1, genesis))))
        .unwrap();
    let env = last_meta_op(r);
    let _ = to.e.apply_remote_all(&mut to.db, &env);
}

/// **Whoever can open an epoch can read the revocation it was minted for.** C
/// writes to the vault-meta stream under a key only it and R have, and revokes
/// Q. The others held the new epoch, not the revocation, and Q's certificate had
/// one of them seal the epoch to Q.
#[test]
fn a_revocation_is_read_by_everybody_who_is_sent_its_epoch() -> Result<(), TestCaseError> {
    check(&Case {
        b_out: vec![Step::Plant {
            to: C,
            meta: true,
            at: At::Above(1),
            ground: false,
            names: Names::TheOthers,
            hidden: false,
        }],
        r_out: vec![Step::Publish {
            who: Q,
            to: FOUNDER,
        }],
        q_out: vec![Step::Write { who: C }],
        ..Case::default()
    })
}

/// **A key a cut-off device minted before it heard is kept back like one it
/// planted.** R rotates for Q's cut, which it hears of before its own.
#[test]
fn a_key_a_cut_off_device_minted_is_not_owed_to_anybody() -> Result<(), TestCaseError> {
    let all = |from, to| Step::All { from, to };
    check(&Case {
        b_out: vec![
            Step::Publish {
                who: A,
                to: FOUNDER,
            },
            all(A, FOUNDER),
        ],
        q_out: vec![all(C, R), all(A, R)],
        b_back: vec![all(R, FOUNDER)],
        after: vec![all(C, A)],
        ..Case::default()
    })
}

/// **An epoch of an older build that lost touch costs one above it, whoever
/// writes first.** B wrote under R's vault-meta key and passed it to the founder,
/// which can follow B's log. A cannot, and mints once.
#[test]
fn an_older_build_that_lost_touch_costs_one_epoch() -> Result<(), TestCaseError> {
    let plant = |to, meta, at| Step::Plant {
        to,
        meta,
        at,
        ground: false,
        names: Names::Nobody,
        hidden: false,
    };
    check(&Case {
        b_out: vec![
            Step::Publish {
                who: B,
                to: FOUNDER,
            },
            plant(B, true, At::Live),
        ],
        q_out: vec![
            plant(Q, false, At::Above(3)),
            Step::Write { who: B },
            Step::Publish {
                who: FOUNDER,
                to: A,
            },
        ],
        older_b: true,
        ..Case::default()
    })
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    proptest::collection::vec(step(), 0..16)
}

/// What happens between the revocations, the withdrawal and the end.
#[derive(Debug, Default)]
struct Case {
    b_out: Vec<Step>,
    r_out: Vec<Step>,
    q_out: Vec<Step>,
    b_back: Vec<Step>,
    after: Vec<Step>,
    older_b: bool,
    q_first: bool,
    reorders: bool,
}

fn check(case: &Case) -> Result<(), TestCaseError> {
    begin_case();
    let Case {
        b_out,
        r_out,
        q_out,
        b_back,
        after,
        older_b,
        q_first,
        reorders,
    } = case;
    let mut run = Run::new(*older_b, *reorders);
    let (b, r, q) = (run.n[B].id(), run.n[R].id(), run.n[Q].id());
    run.n[B].is_older_build(*older_b);

    run.n[A].revoke(b);
    run.note_keys(A);
    run.play(b_out, &STAYED);
    let revoke = [(A, r), (C, q)];
    let (first, second) = if *q_first { (1, 0) } else { (0, 1) };
    run.n[revoke[first].0].revoke(revoke[first].1);
    run.note_keys(revoke[first].0);
    run.play(r_out, &STAYED);
    run.n[revoke[second].0].revoke(revoke[second].1);
    run.note_keys(revoke[second].0);
    run.play(q_out, &STAYED);
    run.assert_closed_to(B);
    prop_assert_eq!(run.n[A].withdraw(b).outcome, WithdrawalOutcome::Reinstated);
    run.note_keys(A);
    run.play(b_back, &STAYED);
    run.play(after, &MEMBERS);
    run.settle();
    // ADR-0056 §4: an epoch a third device minted before it heard of the
    // withdrawal reaches B when the withdrawal is repeated.
    run.n[A].withdraw(b);
    run.note_keys(A);
    run.settle();

    for who in MEMBERS {
        prop_assert!(CUT.iter().all(|&target| run.knows_is_cut(who, target)));
    }
    // Everybody writes at once, then once more in turn.
    let before = MEMBERS.map(|who| unheard::minted(&run.n[who]));
    for who in STAYED {
        run.write(who, true);
    }
    run.settle();
    let apart = run.is_b_apart();
    let members = if apart { &MEMBERS[..3] } else { &MEMBERS[..] };
    run.write(B, !apart);
    run.settle();
    let settled = MEMBERS.map(|who| unheard::minted(&run.n[who]));
    for (before, settled) in before.iter().zip(&settled) {
        prop_assert!(*settled <= before + 2, "one mint for each Stream at most");
    }
    // Narrowed (3 of 5): beside an older B that lost touch, each device that
    // stayed writes once more before the account has to be settled. Only those B
    // passed R's key to can follow B's log. The epoch B has just minted is one
    // the others may not write under, and the first of them to write mints one
    // above. ADR-0041 §Decision 4, "Beside `core-v0.2.0`". Shown by
    // `limits::an_older_build_that_lost_touch_costs_one_epoch`.
    if apart {
        for who in STAYED {
            run.write(who, true);
            run.settle();
        }
    }
    let settled = MEMBERS.map(|who| unheard::minted(&run.n[who]));
    for &who in members {
        run.write(who, true);
        run.settle();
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
    // Every Stream has a key to write under now, so nothing is minted for one.
    for &who in members {
        prop_assert_eq!(run.rest(who), 0, "device {} mints unasked", who);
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

    check_what_is_read(&mut run, apart)
}

/// The ids of the keys `n` minted.
fn made_by(n: &Node) -> Vec<[u8; 8]> {
    let sql = "SELECT key_id FROM stream_keys WHERE source = 'local'";
    let mut stmt = n.db.conn().prepare(sql).unwrap();
    let ids = stmt.query_map([], |r| r.get(0)).unwrap();
    ids.collect::<rusqlite::Result<_>>().unwrap()
}

/// Every op `db` holds in the order it came, which is the order a relay sends
/// them on in: nothing before what its author had read.
fn arrived(db: &Db) -> Vec<Vec<u8>> {
    let sql = "SELECT envelope FROM ops ORDER BY rowid";
    let mut stmt = db.conn().prepare(sql).unwrap();
    let envs = stmt.query_map([], |r| r.get(0)).unwrap();
    envs.collect::<rusqlite::Result<_>>().unwrap()
}

/// Every op `n` wrote itself, by stream.
fn own_ops(n: &Node) -> Vec<Vec<u8>> {
    let sql = "SELECT envelope FROM ops WHERE device_id = ? ORDER BY stream_id, seq";
    let mut stmt = n.db.conn().prepare(sql).unwrap();
    let envs = stmt.query_map([&n.id()[..]], |r| r.get(0)).unwrap();
    envs.collect::<rusqlite::Result<_>>().unwrap()
}

/// What each device reads at the end. `apart` says that B has lost touch.
fn check_what_is_read(run: &mut Run, apart: bool) -> Result<(), TestCaseError> {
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
        // Narrowed (2 of 5): B is not owed a key a cut-off device made and only
        // such a device wrote under. R and Q mint too, until they hear that they
        // are cut off, and such a key is kept back like a planted one. ADR-0041
        // §Decision 4, "What a backfill sends". Shown by
        // `limits::a_key_a_cut_off_device_minted_is_kept_back`.
        let mut theirs = run.planted.clone();
        for i in CUT {
            theirs.extend(made_by(&run.n[i]));
        }
        let Node { e, db } = &mut run.n[A];
        let keys = db
            .with_tx(|tx| {
                let mut keys = Vec::new();
                let known = e.known_identities(tx)?;
                for k in e
                    .keychain
                    .account_stream_keys_tx(tx, &known)
                    .unwrap()
                    .carried
                {
                    let at = [(k.epoch, k.key.clone())];
                    if !theirs.contains(&stream_key_id(&k.key))
                        || !written_under(tx, &k.stream_id, &at, Author::NotCutOff)?.is_empty()
                    {
                        keys.push(k);
                    }
                }
                Ok(keys)
            })
            .unwrap();
        for k in keys {
            let held = run.n[B].e.keychain.stream_keys_at(&k.stream_id, k.epoch);
            prop_assert!(held.contains(&k.key), "B lacks a key A holds");
        }
    }
    run.assert_holders_are_devices();
    Ok(())
}

/// **A device taken back passes on no key its writer kept from another.** R
/// planted keys with A, which wrote, and A's keys then reached B, which had not
/// heard of everything A had. B sealed one of them to R.
#[test]
fn a_device_taken_back_keeps_a_members_key_from_whom_it_was_kept() -> Result<(), TestCaseError> {
    let plant = |meta, at, hidden| Step::Plant {
        to: A,
        meta,
        at,
        ground: false,
        names: Names::Nobody,
        hidden,
    };
    check(&Case {
        b_out: vec![plant(true, At::Live, false), plant(false, At::Zero, true)],
        q_out: vec![Step::Write { who: A }],
        ..Case::default()
    })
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

    /// It does not notice the rule of #1600 (`Keychain::is_early_tx`): 1000 cases
    /// pass without it. Whoever revokes a device here makes the next
    /// keys at once, so a device that has them and not the revocation has a hole in
    /// their maker's log, and `Keychain::maker_is_unheard_tx` holds them back. The rule
    /// is for a key that another device makes. `early` tests that.
    ///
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
        reorders in any::<bool>(),
    ) {
        check(&Case {
            b_out,
            r_out,
            q_out,
            b_back,
            after,
            older_b,
            q_first,
            reorders,
        })?;
    }
}
