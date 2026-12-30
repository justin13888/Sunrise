//! A small model of an account whose devices hear replacements and removals in any order,
//! over [`takes`] itself. What the engine does with the answer is in
//! `engine::tests::planted_keys::contest`.
//!
//! The relay delivers what it likes, when it likes. Devices 0 to `MEMBERS` were in the
//! account at the start and [`REMOVED`] was removed by an honest one. It holds the secret
//! of each identity that was in force before its removal, and signs what it likes under
//! its own name. It can also hand the secret to a device it made up.

use std::collections::{BTreeMap, BTreeSet};

use super::{takes, way, Id, Offered};
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::{RngExt, SeedableRng};

const MEMBERS: u8 = 5;
const REMOVED: Id = [0; 16];
const GENESIS: Id = [100; 16];
/// A device that [`REMOVED`] made up and certified under an old identity.
const MADE_UP: Id = [50; 16];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Replaced { from: Id, to: Id, maker: Id },
    Removed { device: Id },
}

/// What one device has: the ops in the order it heard them, and its choices.
#[derive(Debug, Clone, Default)]
struct Device {
    me: Id,
    heard: Vec<Op>,
    choices: BTreeMap<Id, Id>,
}

impl Device {
    fn new(me: Id) -> Self {
        Self {
            me,
            ..Self::default()
        }
    }

    fn follows(&self) -> Vec<Id> {
        let next = |at: &Id| Ok::<_, ()>(self.choices.get(at).copied());
        way(GENESIS, |id| *id, next).unwrap()
    }

    fn removed(&self) -> BTreeSet<Id> {
        let named = |op: &Op| match op {
            Op::Removed { device } => Some(*device),
            Op::Replaced { .. } => None,
        };
        self.heard.iter().filter_map(named).collect()
    }

    fn offered(&self, at: Id) -> Vec<Offered> {
        let of = |op: &Op| match op {
            Op::Replaced { from, to, maker } if *from == at => Some(Offered {
                to: *to,
                maker: *maker,
            }),
            _ => None,
        };
        self.heard.iter().filter_map(of).collect()
    }

    fn hears(&mut self, op: Op) {
        if self.heard.contains(&op) {
            return;
        }
        self.heard.push(op);
        while let Some(at) = self.follows().last().copied() {
            let to = takes(&self.offered(at), &self.me, &self.removed());
            match to {
                Some(to) if !self.follows().contains(&to) => self.choices.insert(at, to),
                _ => break,
            };
        }
    }

    /// What the person is asked about: each identity this device follows a replacement
    /// of, or waits at, that has one it does not follow.
    fn asks(&self) -> BTreeSet<Id> {
        self.follows()
            .iter()
            .flat_map(|at| self.offered(*at))
            .map(|o| o.to)
            .filter(|to| !self.follows().contains(to))
            .collect()
    }
}

fn id(n: u8) -> Id {
    [n; 16]
}

/// The ops of one account: an honest removal and its replacement, in some accounts a race
/// of two honest devices and a later replacement, a false removal, and what the removed
/// device makes of the identities whose secret it has.
fn account(rng: &mut StdRng) -> Vec<Op> {
    let mut next = 100;
    let mut replaced = |from: Id, maker: Id| {
        next += 1;
        let to = id(next);
        Op::Replaced { from, to, maker }
    };
    let mut ops = vec![Op::Removed { device: REMOVED }, replaced(GENESIS, id(1))];
    if rng.random() {
        ops.push(replaced(GENESIS, id(2)));
    }
    if rng.random() {
        ops.push(replaced(id(101), id(3)));
    }
    if rng.random() {
        ops.push(Op::Removed { device: id(1) });
    }
    for _ in 0..rng.random_range(1..4) {
        let theirs = replaced(GENESIS, REMOVED);
        ops.push(theirs);
        if let Op::Replaced { to, .. } = theirs {
            ops.push(replaced(to, REMOVED));
        }
    }
    ops
}

fn seeds() -> impl Iterator<Item = StdRng> {
    (0..4000).map(StdRng::seed_from_u64)
}

/// **I0: no device leaves what it follows**, whatever it hears later and however often.
#[test]
fn no_device_moves_by_itself() {
    for mut rng in seeds() {
        let mut ops = account(&mut rng);
        for me in 0..MEMBERS {
            ops.shuffle(&mut rng);
            let mut device = Device::new(id(me));
            for op in ops.iter().chain(&ops) {
                let before = device.follows();
                device.hears(*op);
                assert_eq!(device.follows()[..before.len()], before);
            }
        }
    }
}

/// **I1: a device that heard of the removal before the removed device's replacement is
/// never under one that the removed device made.** The relay is honest about that much
/// and may hold back anything else.
#[test]
fn a_removal_heard_first_leaves_nobody_under_the_removed_device() {
    let by_removed = |op: &Op| matches!(op, Op::Replaced { maker, .. } if *maker == REMOVED);
    for mut rng in seeds() {
        let mut ops = account(&mut rng);
        let theirs: BTreeSet<Id> = ops
            .iter()
            .filter(|op| by_removed(op))
            .filter_map(|op| match op {
                Op::Replaced { to, .. } => Some(*to),
                Op::Removed { .. } => None,
            })
            .collect();
        for me in 1..MEMBERS {
            ops.shuffle(&mut rng);
            let removal = Op::Removed { device: REMOVED };
            let kept = rng.random_range(1..=ops.len());
            let told = ops.iter().filter(|op| **op != removal).take(kept);
            let mut device = Device::new(id(me));
            let first = told.clone().position(by_removed).unwrap_or(0);
            for (at, op) in told.enumerate() {
                if at == rng.random_range(0..=first) || at == first {
                    device.hears(removal);
                }
                device.hears(*op);
            }
            assert!(device.follows().iter().all(|to| !theirs.contains(to)));
        }
    }
}

/// **I2: every device that has a competing replacement asks about it**, whichever of the
/// two it follows and in whatever order they came.
#[test]
fn every_device_that_has_both_asks() {
    for mut rng in seeds() {
        let mut ops = account(&mut rng);
        for me in 0..MEMBERS {
            ops.shuffle(&mut rng);
            let mut device = Device::new(id(me));
            for op in &ops {
                device.hears(*op);
            }
            let follows = device.follows();
            for at in &follows {
                let rivals = device.offered(*at);
                for rival in rivals.iter().filter(|o| !follows.contains(&o.to)) {
                    assert!(device.asks().contains(&rival.to));
                }
            }
            // One waits only where every maker it knows of was removed.
            let waits_with = device.offered(*follows.last().unwrap());
            assert!(waits_with
                .iter()
                .all(|o| device.removed().contains(&o.maker)));
        }
    }
}

/// **What the rule does not stop**: a device that hears the removed one first follows it,
/// and so does one that is shown a maker nobody removed, which the removed device made up.
/// Both stay until the person chooses, and both ask as soon as they have the honest one.
#[test]
fn a_device_that_was_fooled_stays_and_asks() {
    let removal = Op::Removed { device: REMOVED };
    let honest = Op::Replaced {
        from: GENESIS,
        to: id(101),
        maker: id(1),
    };
    for (maker, heard_first) in [(REMOVED, false), (MADE_UP, true)] {
        let theirs = Op::Replaced {
            from: GENESIS,
            to: id(102),
            maker,
        };
        let mut device = Device::new(id(2));
        let order = if heard_first {
            [removal, theirs]
        } else {
            [theirs, removal]
        };
        for op in order.into_iter().chain([honest]) {
            device.hears(op);
        }
        assert_eq!(device.follows(), [GENESIS, id(102)]);
        assert_eq!(device.asks(), BTreeSet::from([id(101)]));
    }
}

/// A device takes what it made itself, whoever says that it was removed.
#[test]
fn a_device_takes_its_own_whatever_is_said_of_it() {
    let offered = [
        Offered {
            to: id(101),
            maker: id(3),
        },
        Offered {
            to: id(102),
            maker: id(1),
        },
    ];
    let removed = BTreeSet::from([id(1), id(3)]);
    assert_eq!(takes(&offered, &id(1), &removed), Some(id(102)));
    assert_eq!(takes(&offered, &id(2), &removed), None);
}
