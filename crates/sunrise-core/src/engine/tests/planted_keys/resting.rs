//! Streams nobody writes to: whether the account's key bundle and its snapshots
//! still carry them, and what that costs (ADR-0041 §Decision 4).
//!
//! Migration 0068 knows no maker for a key that arrived before it. In an account
//! that has cut a device off, nobody writes under such a key until a write mints
//! the next. The bundle and the snapshots leave it out for the same reason, and
//! a relay keeps the ops themselves for thirty days.

use super::identity::{pin, Pin};
use super::unheard::minted;
use super::*;
use crate::engine::{PinnedKeyBundle, SnapshotApplied};
use crate::key_bundle_sync::{settle as settle_pin, Decision};
use std::collections::BTreeMap;
use sunrise_domain::StreamDraft;

const WEEK_MS: u64 = 7 * 86_400_000;

impl Node {
    /// This device's clock says `now_ms` from here on.
    fn at(&mut self, now_ms: u64) {
        self.e.clock = Arc::new(FakeClock(PLMutex::new(now_ms)));
        let hlc = crate::config::MonotonicHlc::new(Arc::clone(&self.e.clock));
        self.e.hlc = Arc::new(hlc);
    }

    /// An op that says this device is there and does nothing else: a key envelope
    /// to a device nobody has.
    fn says_something(&mut self) {
        let op = InnerOp::KeyEnvelope(KeyEnvelopePayload {
            stream_id: META_STREAM,
            epoch: 1,
            recipient: Recipient::Device([0xdd; 16]),
            key_id: [0; 8],
            hpke_ciphertext: vec![0; 80],
            held_by: Vec::new(),
            after: Vec::new(),
            identity: None,
        });
        let (e, now_ms) = (&self.e, self.e.clock.now_ms());
        self.db
            .with_tx(|tx| e.emit_control_op(tx, &op, now_ms, None))
            .unwrap();
    }

    /// Leave of what is known about keys what migration 0068 does: who sent each
    /// one here, and whom an epoch was sealed to, said by nobody.
    fn upgraded(&mut self) {
        let sql = "DELETE FROM stream_key_origins;
             UPDATE OR IGNORE stream_key_holders SET named_by = x''
              WHERE named_by != holder_device_id;
             DELETE FROM stream_key_holders
              WHERE named_by NOT IN (x'', holder_device_id);";
        self.db.conn().execute_batch(sql).unwrap();
    }

    /// A Stream of its own with one task in it.
    fn stream_with_a_task(&mut self) -> ([u8; 16], EntityRef) {
        let draft = StreamDraft {
            name: "Written once".into(),
            ..Default::default()
        };
        let made = self.e.apply(&mut self.db, Command::CreateStream(draft));
        let stream = made.unwrap().entity;
        let task = Command::CreateTask(TaskDraft {
            title: "Written once".into(),
            stream_id: Some(stream),
            ..Default::default()
        });
        let task = self.e.apply(&mut self.db, task).unwrap().entity;
        (*stream.bytes(), task)
    }
}

/// What the relay has left once it dropped every op: the bundle it pins, and the
/// last snapshot record of each Stream.
#[derive(Default)]
struct Trimmed {
    bundle: Option<Pin>,
    records: BTreeMap<[u8; 16], Vec<u8>>,
}

impl Trimmed {
    /// One session of `n`, once it has read everything: what it mints for
    /// others to be able to read, then its records and the bundle.
    fn session(&mut self, n: &mut Node, streams: &[[u8; 16]]) {
        n.e.mint_for_resting_streams(&mut n.db).unwrap();
        for stream in streams {
            let record = n.e.write_stream_snapshot(&mut n.db, stream).unwrap();
            if let Some(record) = record {
                self.records.insert(*stream, record);
            }
        }
        let plan = n.e.key_bundle_plan(&mut n.db).unwrap().unwrap();
        let (decision, plan) = match self.bundle.as_ref() {
            None => (Decision::Replace, plan),
            Some(pinned) => {
                let judged = n.e.judge_pinned_key_bundle(&n.db, pinned).unwrap();
                assert!(matches!(
                    judged,
                    PinnedKeyBundle::Valid(_) | PinnedKeyBundle::Own(_)
                ));
                settle_pin(&plan, &judged, &pinned.digest)
            }
        };
        if decision == Decision::Replace {
            self.bundle = Some(pin(n, &plan));
        }
    }

    /// A vault restored from the recovery code, from this and nothing else.
    fn recovered(&self, now_ms: u64) -> Node {
        let clock = Arc::new(FakeClock(PLMutex::new(now_ms)));
        let mut n = Node {
            e: engine_random_keys(ROOT, [9; 32], clock),
            db: db_root(ROOT),
        };
        let bundle = self.bundle.as_ref().unwrap();
        n.e.apply_key_bundle(&mut n.db, bundle).unwrap();
        // The vault-meta stream's sorts first, and says who wrote the rest.
        for (stream, record) in &self.records {
            let (applied, _) = n.e.apply_snapshot(&mut n.db, record).unwrap();
            assert!(
                matches!(applied, SnapshotApplied::Applied { .. }),
                "{stream:?}: {applied:?}"
            );
        }
        n
    }
}

/// **An account that cut a device off before the upgrade is still recovered from
/// the code once the relay has dropped its ops** (D5). Two devices are left.
/// Each made a Stream the other never writes to, and nobody writes to either
/// again. One of the two may still run `core-v0.2.0`.
///
/// A Stream costs one epoch from each device at most, and nothing once both have
/// heard of it.
#[test]
fn an_upgraded_account_nobody_writes_to_is_recovered_after_the_trim() {
    for older in [None, Some(FOUNDER), Some(A)] {
        for at_once in [false, true] {
            let what = format!("older {older:?}, at once {at_once}");
            let mut n = account(3);
            let cut = n[B].id();
            // Not by the founder, whose revocation moves the identity on too.
            n[A].revoke(cut);
            settle(&mut n);
            n.truncate(2);
            let made = [n[FOUNDER].stream_with_a_task(), n[A].stream_with_a_task()];
            settle(&mut n);
            let mut streams = vec![META_STREAM, PRIVATE_DOMAIN_BYTES];
            streams.extend(made.iter().map(|(stream, _)| *stream));
            for (i, node) in n.iter_mut().enumerate() {
                node.upgraded();
                node.is_older_build(older == Some(i));
            }

            let mut relay = Trimmed::default();
            let before = [minted(&n[FOUNDER]), minted(&n[A])];
            let mut last = before;
            for week in 1..=4 {
                let now_ms = T0 + week * WEEK_MS;
                for node in &mut n {
                    node.at(now_ms);
                }
                for i in [FOUNDER, A] {
                    relay.session(&mut n[i], &streams);
                    if !at_once {
                        settle_with(&mut n, true);
                    }
                }
                settle_with(&mut n, true);
                let now = [minted(&n[FOUNDER]), minted(&n[A])];
                if week == 1 {
                    let most = i64::try_from(streams.len()).unwrap();
                    for (now, before) in now.iter().zip(before) {
                        assert!(now - before <= most, "{what}");
                    }
                } else {
                    assert_eq!(now, last, "{what}: week {week} mints again");
                }
                last = now;
            }

            let recovered = relay.recovered(T0 + 5 * WEEK_MS);
            for (stream, task) in made {
                assert!(recovered.reads(task), "{what}: {stream:?} is lost");
            }
        }
    }
}

/// Everything a week later: each device's clock, and one session of each, in
/// turn, with everything delivered after it.
fn a_week_later(n: &mut [Node], relay: &mut Trimmed, now_ms: &mut u64, streams: &[[u8; 16]]) {
    *now_ms += WEEK_MS;
    for node in n.iter_mut() {
        node.at(*now_ms);
    }
    for i in 0..n.len() {
        relay.session(&mut n[i], streams);
        settle_with(n, false);
    }
}

/// **So is a Stream made by a device that had not heard of the revocation.** It
/// sealed the Stream's key to the revoked device. Nothing was upgraded.
#[test]
fn a_stream_a_revoked_device_was_given_is_recovered_after_the_trim() {
    let mut n = account(3);
    let cut = n[B].id();
    n[A].revoke(cut);
    let (stream, task) = n[FOUNDER].stream_with_a_task();
    settle(&mut n);
    n.truncate(2);
    let streams = [META_STREAM, PRIVATE_DOMAIN_BYTES, stream];
    let (mut relay, mut now_ms) = (Trimmed::default(), T0);
    let before = minted(&n[FOUNDER]) + minted(&n[A]);
    for _ in 0..3 {
        a_week_later(&mut n, &mut relay, &mut now_ms, &streams);
    }
    let cost = minted(&n[FOUNDER]) + minted(&n[A]) - before;
    assert!(cost <= 3, "{cost} epochs for three Streams");
    assert!(relay.recovered(now_ms).reads(task));
}

/// **So is one made for an account identity that was replaced, with nobody removed**
/// (D14). The recovery code was retired. The device that made the Stream had not heard,
/// so nobody who has writes under its key, and no device is cut off.
#[test]
fn a_stream_for_a_retired_identity_is_recovered_after_the_trim() {
    let mut n = account(2);
    let keep_recovery_code = false;
    let Node { e, db } = &mut n[FOUNDER];
    e.apply(db, Command::RotateIdentity { keep_recovery_code })
        .unwrap();
    let (stream, task) = n[A].stream_with_a_task();
    settle(&mut n);
    let streams = [META_STREAM, PRIVATE_DOMAIN_BYTES, stream];
    let (mut relay, mut now_ms) = (Trimmed::default(), T0);
    let count = |n: &[Node]| minted(&n[FOUNDER]) + minted(&n[A]);
    let before = count(&n);
    a_week_later(&mut n, &mut relay, &mut now_ms, &streams);
    let after = count(&n);
    assert!(after - before <= 3, "{} epochs", after - before);
    for _ in 0..2 {
        a_week_later(&mut n, &mut relay, &mut now_ms, &streams);
    }
    assert_eq!(count(&n), after, "a later week mints again");

    let mut restored = super::identity::from_the_code(&mut n, FOUNDER, FOUNDER);
    restored.at(now_ms);
    for (stream, record) in &relay.records {
        let (applied, _) = restored.e.apply_snapshot(&mut restored.db, record).unwrap();
        assert!(
            matches!(applied, SnapshotApplied::Applied { .. }),
            "{stream:?}: {applied:?}"
        );
    }
    assert!(restored.reads(task), "{stream:?} is lost");
}

/// `who` runs the pass and nothing else. Returns how many epochs it minted.
fn rests(n: &mut Node) -> usize {
    n.e.mint_for_resting_streams(&mut n.db).unwrap()
}

/// `a` and `b`, the one with the lower id first.
fn by_id(n: &[Node], a: usize, b: usize) -> [usize; 2] {
    if n[a].id() < n[b].id() {
        [a, b]
    } else {
        [b, a]
    }
}

/// Two members and a Stream the one with the id `made` says made, before it
/// heard that R is cut off. The other cut it off.
fn made_by_an_unaware(made: impl Fn([usize; 2]) -> usize) -> (Vec<Node>, [usize; 2], [u8; 16]) {
    let mut n = account(4);
    let pair = by_id(&n, A, B);
    let maker = made(pair);
    let other = if maker == A { B } else { A };
    let cut = n[R].id();
    n[other].revoke(cut);
    let (stream, _) = n[maker].stream_with_a_task();
    hear(&mut n, maker, other);
    (n, [maker, other], stream)
}

/// `to` is sent everything `from` holds.
fn hear(n: &mut [Node], from: usize, to: usize) {
    let (to, from) = two(n, to, from);
    deliver(&from.e, &from.db, &to.e, &mut to.db, false);
}

/// **The device with the higher id mints where the one that made the key is
/// gone**, and not while it is heard from.
#[test]
fn a_key_is_left_to_its_maker_until_that_is_silent() {
    let (mut n, [maker, other], stream) = made_by_an_unaware(|[low, _]| low);
    let half = WEEK_MS / 2;
    n[other].at(T0 + half);
    assert_eq!(rests(&mut n[other]), 0, "the key is new");
    n[other].at(T0 + WEEK_MS);
    n[maker].at(T0 + WEEK_MS);
    n[maker].says_something();
    hear(&mut n, maker, other);
    n[other].at(T0 + WEEK_MS + half);
    assert_eq!(rests(&mut n[other]), 0, "the maker is there");
    let late = T0 + 2 * WEEK_MS + half;
    n[other].at(late);
    assert!(rests(&mut n[other]) > 0, "the maker is gone");
    assert_eq!(rests(&mut n[other]), 0);
    assert!(carries(&mut n[other], stream));
}

/// **The one with the lower id waits a week and no longer**, though the maker is
/// heard from (D8).
#[test]
fn the_lower_of_two_devices_does_not_wait_for_the_other() {
    let (mut n, [maker, other], stream) = made_by_an_unaware(|[_, high]| high);
    n[other].at(T0 + WEEK_MS / 2);
    assert_eq!(rests(&mut n[other]), 0, "the key is new");
    let late = T0 + WEEK_MS;
    for i in [maker, other] {
        n[i].at(late);
    }
    n[maker].says_something();
    hear(&mut n, maker, other);
    assert!(rests(&mut n[other]) > 0);
    assert_eq!(rests(&mut n[other]), 0);
    assert!(carries(&mut n[other], stream));
}

/// Whether the bundle `n` would publish has the live key of `stream`.
fn carries(n: &mut Node, stream: [u8; 16]) -> bool {
    let live = writes_under(n, stream).0;
    let plan = plan_of(n);
    plan.manifest
        .iter()
        .any(|entry| entry.stream_id == stream && entry.epoch == live)
}

/// **A maker another device named is not waited for** (D7). B is `core-v0.2.0`,
/// and like the founder has not heard that R is cut off. It makes a Stream. The
/// founder has it from B's copy for the identity that B made the key, and tells a
/// device B did not know. That one hears of the revocation. B is heard from, and mints for nothing but a write.
#[test]
fn an_older_maker_that_another_device_named_is_not_waited_for() {
    let mut n = account(4);
    let cut = n[R].id();
    let b_id = n[B].id();
    n[A].revoke(cut);
    // B's id is the lower one, so that the new device would wait for it.
    let j = (9..).map(|seed| joiner(&mut n[FOUNDER], seed));
    let j = { j }.find(|j| b_id < j.id()).unwrap();
    n.push(j);
    let new = n.len() - 1;
    n[B].is_older_build(true);
    let (stream, _) = n[B].stream_with_a_task();
    hear(&mut n, B, FOUNDER);
    hear(&mut n, new, FOUNDER);
    hear(&mut n, FOUNDER, new);
    hear(&mut n, A, new);
    let named: i64 = n[new]
        .db
        .conn()
        .query_row(
            "SELECT count(*) FROM stream_key_origins
             WHERE stream_id = ? AND made_by = ? AND named_by != made_by AND known_from_seq = 0",
            params![&stream[..], &b_id[..]],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(named, 1, "the founder says that B made the key");

    n[new].at(T0 + WEEK_MS);
    n[B].at(T0 + WEEK_MS);
    n[B].says_something();
    hear(&mut n, B, new);
    assert!(rests(&mut n[new]) > 0);
    assert!(carries(&mut n[new], stream));
}

/// The founder and A, each having cut off a device the other still trusts, and
/// neither ever hearing of the other's.
fn never_agreeing() -> Vec<Node> {
    let mut n = account(4);
    for (who, cut) in [(FOUNDER, B), (A, R)] {
        let cut = n[cut].id();
        let sql = "INSERT INTO device_read_bounds (device_id, first_bound_at_ms) VALUES (?, 1)";
        n[who].db.conn().execute(sql, [&cut[..]]).unwrap();
        for stream in [META_STREAM, PRIVATE_DOMAIN_BYTES] {
            writes_under(&mut n[who], stream);
        }
        settle_with(&mut n, false);
    }
    n
}

/// **Two devices that would each wait for the other's Stream do not lose it to a
/// recovery** (D8). Each made a Stream and may not write under the other's key,
/// so neither bundle had both, and neither device published over the other's.
#[test]
fn two_devices_that_never_agree_are_recovered_after_the_trim() {
    let mut n = never_agreeing();
    let made = [n[FOUNDER].stream_with_a_task(), n[A].stream_with_a_task()];
    settle_with(&mut n, false);
    n.truncate(2);
    let mut streams = vec![META_STREAM, PRIVATE_DOMAIN_BYTES];
    streams.extend(made.iter().map(|(stream, _)| *stream));
    let (mut relay, mut now_ms) = (Trimmed::default(), T0);
    let count = |n: &[Node]| minted(&n[FOUNDER]) + minted(&n[A]);
    let mut before = count(&n);
    for week in 1..=6 {
        for node in &mut n {
            node.says_something();
        }
        a_week_later(&mut n, &mut relay, &mut now_ms, &streams);
        let now = count(&n);
        assert!(now - before <= 4 && (week == 1 || now == before), "{week}");
        before = now;
    }
    let recovered = relay.recovered(now_ms);
    for (stream, task) in made {
        assert!(recovered.reads(task), "{stream:?} is lost");
    }
}

/// **Two devices whose read bounds never agree do not mint in turn.** Each has cut
/// off a device the other still trusts, so each finds what the other mints sealed
/// to a device it has cut off.
#[test]
fn read_bounds_that_never_agree_do_not_cost_an_epoch_a_week() {
    let mut n = never_agreeing();
    n.truncate(2);
    let count = |n: &[Node]| minted(&n[FOUNDER]) + minted(&n[A]);
    let before = count(&n);
    for week in 1..=8 {
        let now_ms = T0 + week * WEEK_MS;
        n[FOUNDER].at(now_ms);
        n[A].at(now_ms);
        for i in [FOUNDER, A] {
            n[i].says_something();
            let Node { e, db } = &mut n[i];
            e.mint_for_resting_streams(db).unwrap();
            settle_with(&mut n, false);
        }
    }
    let cost = count(&n) - before;
    assert!(cost <= 4, "{cost} epochs in eight weeks");
}
