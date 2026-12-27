//! Streams nobody writes to: whether the account's key bundle and its snapshots
//! still carry them, and what that costs (ADR-0041 §Decision 4).
//!
//! Migration 0068 knows no maker for a key that arrived before it. In an account
//! that has cut a device off, nobody writes under such a key until a write mints
//! the next. The bundle and the snapshots leave it out for the same reason, and
//! a relay keeps the ops themselves for thirty days.

use super::unheard::minted;
use super::*;
use crate::engine::{PinnedKeyBundle, SnapshotApplied};
use crate::key_bundle_sync::{decide, Decision};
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
    bundle: Option<Vec<u8>>,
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
        let publishes = self.bundle.as_ref().is_none_or(|pinned| {
            let judged = n.e.judge_pinned_key_bundle(&n.db, pinned).unwrap();
            assert!(matches!(judged, PinnedKeyBundle::Valid(_)));
            decide(&plan.manifest, &judged) == Decision::Replace
        });
        if publishes {
            self.bundle = Some(n.e.seal_key_bundle(&plan).unwrap());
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

/// **The other device mints where the one that made the key is gone**, and not
/// while it is heard from.
#[test]
fn a_key_is_left_to_its_maker_until_that_is_silent() {
    let mut n = account(3);
    let cut = n[B].id();
    n[A].revoke(cut);
    let (stream, task) = n[FOUNDER].stream_with_a_task();
    let to_a = |n: &mut Vec<Node>| {
        let (to, from) = two(n, A, FOUNDER);
        deliver(&from.e, &from.db, &to.e, &mut to.db, true);
    };
    to_a(&mut n);
    let pass = |n: &mut Node| n.e.mint_for_resting_streams(&mut n.db).unwrap();
    let half = WEEK_MS / 2;
    n[A].at(T0 + half);
    assert_eq!(pass(&mut n[A]), 0, "the key is new");
    n[A].at(T0 + WEEK_MS);
    n[FOUNDER].at(T0 + WEEK_MS);
    n[FOUNDER].says_something();
    to_a(&mut n);
    n[A].at(T0 + WEEK_MS + half);
    assert_eq!(pass(&mut n[A]), 0, "the founder is there");
    let late = T0 + 2 * WEEK_MS + half;
    n[A].at(late);
    assert!(pass(&mut n[A]) > 0, "the founder is gone");
    assert_eq!(pass(&mut n[A]), 0);
    let mut relay = Trimmed::default();
    let streams = [META_STREAM, PRIVATE_DOMAIN_BYTES, stream];
    relay.session(&mut n[A], &streams);
    assert!(relay.recovered(late).reads(task));
}

/// **Two devices whose read bounds never agree do not mint in turn.** Each has cut
/// off a device the other still trusts, so each finds what the other mints sealed
/// to a device it has cut off.
#[test]
fn read_bounds_that_never_agree_do_not_cost_an_epoch_a_week() {
    let mut n = account(4);
    for (who, cut) in [(FOUNDER, B), (A, R)] {
        let cut = n[cut].id();
        let sql = "INSERT INTO device_read_bounds (device_id, first_bound_at_ms) VALUES (?, 1)";
        n[who].db.conn().execute(sql, [&cut[..]]).unwrap();
        let streams = [META_STREAM, PRIVATE_DOMAIN_BYTES];
        for stream in streams {
            writes_under(&mut n[who], stream);
        }
        settle_with(&mut n, false);
    }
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
