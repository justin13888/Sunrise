//! Everything at once: devices that write, read late or not at all, pin over
//! each other, restart and join, one that was revoked and one that wrote two
//! histories, and a relay that fails (#1538).

use super::forks::titles;
use super::*;
use std::collections::BTreeSet;

mod deaf;

/// One thing that happens in the account. A device is named by its place among
/// those that may do it.
#[derive(Debug, Clone, Copy)]
pub(super) enum Step {
    /// A device writes a task.
    Write(usize),
    /// The copy of a device writes one, which only [`Storm::whole`] receives
    /// now, and the copied device when it reads.
    WriteOther,
    /// A device reads some of what it has not, oldest first.
    Read(usize, usize),
    /// The relay evicts what a device has not read.
    Evict(usize),
    /// A device of `core-v0.2.0` pins its own record over whatever is there.
    PinUnread(usize),
    /// The pin is one the revoked device left: its record as it is, one that
    /// says it reaches further than any op, one whose chains are not its own,
    /// or one with a broken signature.
    Forge(usize),
    /// A device's session ticks, with the relay failing the calls after the
    /// first few.
    Tick(usize, u32),
    /// A device's process starts again.
    Restart(usize),
    /// Another device joins the account. What was written before is gone.
    Pair,
    /// The relay refuses every upload for a day, in which a device ticks.
    Outage(usize),
    /// A day passes.
    Day,
}

/// The seed of the first device that joins later.
const LATER: u8 = 41;

struct Storm {
    account: Account,
    /// One is revoked, one is copied, and one has every op the relay ever took.
    /// The last two are never away for longer than the relay keeps ops. The
    /// fourth has the least id at first.
    revoked: usize,
    copied: usize,
    whole: usize,
    copy: (Arc<Core>, tempfile::TempDir),
    relay: Relay,
    withheld: Vec<crate::snapshot_sync::Withheld>,
    /// The Inbox ops the relay took, and those each device has not read.
    ops: Vec<Vec<u8>>,
    unread: Vec<Vec<usize>>,
    /// What each device's Inbox held after the step before.
    held: Vec<Vec<String>>,
    written: usize,
    days: u64,
    /// The member the relay keeps something from.
    deaf: Option<deaf::Deaf>,
    /// The keys a member made for an account identity that was replaced.
    outdated: BTreeSet<[u8; 32]>,
}

/// Every key `core` holds.
fn all_keys(core: &Core) -> BTreeSet<[u8; 32]> {
    let held = core.held_stream_keys();
    held.values().flat_map(|e| e.values().copied()).collect()
}

/// `to` reads every vault-meta op `from` ever wrote, in whatever order they
/// apply, but those in `kept_back`.
async fn read_all_meta(from: &Core, to: &Core, kept_back: &[Vec<u8>]) {
    let mut left = from.own_stream_ops(META_STREAM);
    left.retain(|op| !kept_back.contains(op));
    loop {
        let mut refused = Vec::new();
        for op in &left {
            if to.apply_remote_all(op).await.is_err() {
                refused.push(op.clone());
            }
        }
        if refused.is_empty() {
            return;
        }
        assert!(
            refused.len() < left.len(),
            "{} ops do not apply",
            refused.len()
        );
        left = refused;
    }
}

impl Storm {
    /// An account whose founder has the id at `place` among its first four, the
    /// least first, or any. The other ids follow from their seeds, so an order
    /// that needs a certain compactor names the founder's place alone.
    async fn new(place: Option<usize>) -> Self {
        let it = Self::unrevoked(place).await;
        revoke(it.core(it.account.founder), it.core(it.revoked)).await;
        it.share_meta().await;
        it
    }

    /// The same account before one is revoked.
    async fn unrevoked(place: Option<usize>) -> Self {
        let mut account = Account::of(4).await;
        while place.is_some_and(|place| place != account.founder) {
            account = Account::of(4).await;
        }
        // The founder is never the one revoked, since it alone can pair.
        let mut roles: Vec<usize> = (1..4).collect();
        roles.sort_by_key(|d| *d == account.founder);
        let [revoked, copied, whole] = roles[..] else {
            unreachable!()
        };
        let copy = account.fork(copied).await;
        let mut it = Self {
            revoked,
            copied,
            whole,
            relay: relay_pinning(None),
            withheld: (0..4)
                .map(|_| crate::snapshot_sync::Withheld::new())
                .collect(),
            ops: Vec::new(),
            unread: vec![Vec::new(); 4],
            held: vec![Vec::new(); 4],
            written: 0,
            days: 0,
            deaf: None,
            outdated: BTreeSet::new(),
            copy,
            account,
        };
        {
            let mut relay = it.relay.lock();
            relay.heads = Some(Ok(std::collections::HashMap::new()));
            relay.counts = super::super::relay::Counts::Everything;
        }
        // Something of the revoked device's own is in the account.
        it.write(revoked).await;
        for d in 0..4 {
            it.read(d, usize::MAX).await;
        }
        it
    }

    /// Every member reads every other's vault-meta ops.
    async fn share_meta(&self) {
        for _ in 0..2 {
            for from in self.members() {
                for to in self.members().into_iter().filter(|to| *to != from) {
                    let deaf = self.deaf.as_ref();
                    let kept_back = deaf.map_or(&[][..], |deaf| deaf.kept_from(to));
                    read_all_meta(self.core(from), self.core(to), kept_back).await;
                }
            }
        }
        if let Some(deaf) = &self.deaf {
            self.asks_the_deaf(deaf).await;
        }
        for d in self.members() {
            acknowledged(self.core(d));
        }
    }

    fn core(&self, d: usize) -> &Arc<Core> {
        &self.account.devices[d]
    }

    fn members(&self) -> Vec<usize> {
        let all = 0..self.account.devices.len();
        all.filter(|d| *d != self.revoked).collect()
    }

    /// The `n`th member, around.
    fn member(&self, n: usize) -> usize {
        let members = self.members();
        members[n % members.len()]
    }

    async fn write(&mut self, d: usize) {
        self.written += 1;
        let title = format!("Task {:03}", self.written);
        let ops = write(self.core(d), &title).await;
        self.send(d, ops);
    }

    /// The relay takes `ops` of `d`, and every other device has them to read.
    fn send(&mut self, d: usize, ops: Vec<Vec<u8>>) {
        for op in ops {
            for (reader, unread) in self.unread.iter_mut().enumerate() {
                if reader != d {
                    unread.push(self.ops.len());
                }
            }
            self.take(op);
        }
    }

    /// The relay has `op`, and says so when it is asked how far it reaches.
    fn take(&mut self, op: Vec<u8>) {
        let env = sunrise_crypto::decode_envelope(&op).unwrap();
        if let Some(Ok(heads)) = &mut self.relay.lock().heads {
            let head = heads.entry(INBOX).or_default().entry(env.device_id);
            let head = head.or_default();
            *head = env.seq.max(*head);
        }
        self.ops.push(op);
    }

    /// What `d`'s log keeping wrote reaches the relay.
    fn compact(&mut self, d: usize) {
        self.core(d).compact_op_log().unwrap();
        let ops = unsent(self.core(d), INBOX);
        acknowledged(self.core(d));
        self.send(d, ops);
    }

    /// `d` reads the first `n` ops it has not, and says what it holds then.
    async fn read(&mut self, d: usize, n: usize) {
        let n = n.min(self.unread[d].len());
        for op in self.unread[d].drain(..n).collect::<Vec<_>>() {
            // Where it holds the copy's op at that place, it keeps that.
            let read = self.core(d).apply_remote_all(&self.ops[op]).await;
            read.unwrap();
        }
        self.core(d).sync_publish_due_digests();
        let ops = unsent(self.core(d), INBOX);
        acknowledged(self.core(d));
        self.send(d, ops);
    }

    /// One tick of `d`'s session. Returns how many records it uploaded.
    async fn tick(&mut self, d: usize) -> usize {
        let mut session = publisher(&self.account.devices[d], &self.relay);
        session.withheld = std::mem::take(&mut self.withheld[d]);
        session.asked();
        session.tick(MetaRead::Whole).await;
        let uploads = session.asked().2;
        self.withheld[d] = session.withheld;
        uploads
    }

    fn day(&mut self) {
        self.days += 1;
        self.account.pass(DAY);
    }

    async fn step(&mut self, step: Step) {
        match step {
            Step::Write(d) => self.write(self.member(d)).await,
            Step::WriteOther => {
                self.written += 1;
                let title = format!("Task {:03}, by the copy", self.written);
                let ops = write(&self.copy.0, &title).await;
                read(self.core(self.whole), &ops).await;
                // The relay sends a device what is signed as its own, too.
                for op in ops {
                    self.unread[self.copied].push(self.ops.len());
                    self.take(op);
                }
            }
            Step::Read(d, n) => self.read(self.member(d), n).await,
            Step::Evict(d) => {
                let d = self.member(d);
                if d != self.copied && d != self.whole {
                    self.unread[d].clear();
                }
            }
            Step::PinUnread(d) => {
                let own = self.core(self.member(d)).seal_snapshot(INBOX).unwrap();
                if let Ok(own) = own {
                    self.relay.lock().pinned = Some(own.record);
                }
            }
            Step::Forge(how) => {
                let writer = self.core(self.revoked);
                let record = record_of(writer, INBOX);
                let mut forged = match how % 4 {
                    1 => writer.reclaimed_snapshot(&record, 1, |_, seq, _| *seq = u64::MAX >> 2),
                    2 => writer.reclaimed_snapshot(&record, 1, |_, _, root| root[0] ^= 1),
                    _ => record,
                };
                if how % 4 == 3 {
                    *forged.last_mut().unwrap() ^= 1;
                }
                self.relay.lock().pinned = Some(forged);
            }
            Step::Tick(d, calls) => {
                let d = self.member(d);
                self.compact(d);
                self.relay.lock().fails_after = Some(calls);
                assert!(self.tick(d).await <= 3, "in one tick");
                self.relay.lock().fails_after = None;
            }
            Step::Restart(d) => {
                let d = self.member(d);
                self.withheld[d].clear();
                self.account.restart(d).await;
            }
            Step::Pair => self.pair().await,
            Step::Outage(d) => {
                let d = self.member(d);
                self.relay.lock().refuses = true;
                let mut uploads = 0;
                for _ in 0..144 {
                    uploads += self.tick(d).await;
                    self.account.pass(DAY / 144);
                }
                self.days += 1;
                self.relay.lock().refuses = false;
                assert!(uploads <= 9, "{uploads} uploads in a day");
            }
            Step::Day => self.day(),
        }
    }

    async fn pair(&mut self) {
        let seed = LATER + 2 * u8::try_from(self.account.devices.len()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let cfg = repair_cfg(&self.account.clock, dir.path());
        let new = behind_as(seed, self.core(self.account.founder), cfg).await;
        self.account.devices.push(Arc::new(new));
        self.account.dirs.push(dir);
        self.withheld.push(crate::snapshot_sync::Withheld::new());
        self.unread.push(Vec::new());
        self.held.push(Vec::new());
        self.share_meta().await;
    }

    /// Nothing a member's Inbox held before is gone from it.
    async fn nothing_lost(&mut self, after: &str) {
        for d in self.members() {
            let now = titles(self.core(d)).await;
            for title in &self.held[d] {
                assert!(now.contains(title), "device {d} lost {title:?} to {after}");
            }
            self.held[d] = now;
        }
    }

    /// A day of `d`'s session, which catches up from what is pinned at its end.
    /// Returns how many records it uploaded.
    async fn session(&mut self, d: usize) -> usize {
        self.read(d, usize::MAX).await;
        self.compact(d);
        let uploads = self.tick(d).await + self.tick(d).await;
        assert!(uploads <= 3, "device {d} on day {}: {uploads}", self.days);
        let mut transport = EvictingTransport(Arc::clone(&self.relay));
        let mut tried = TriedPins::new();
        crate::snapshot_sync::recover(self.core(d), &mut transport, INBOX, &mut tried).await;
        uploads
    }

    /// `d` holds every edit in `all`.
    async fn has(&self, d: usize, all: &BTreeSet<String>) {
        let held: BTreeSet<String> = titles(self.core(d)).await.into_iter().collect();
        let missing: Vec<_> = all.difference(&held).collect();
        let (revoked, copied, whole) = (self.revoked, self.copied, self.whole);
        assert!(
            missing.is_empty(),
            "device {d} never got {missing:?}; revoked {revoked}, copied {copied}, whole {whole}"
        );
    }

    /// Every member's session goes on for three weeks with a relay that works,
    /// and each catches up from what is pinned. All of them then hold what any
    /// held, which is returned, and only a compactor still uploads.
    async fn settle(mut self) -> (Self, BTreeSet<String>) {
        if self.deaf.as_ref().is_some_and(deaf::Deaf::hears) {
            self.deaf = None;
            self.share_meta().await;
        }
        self.nobody_writes_for_the_old_identity().await;
        for d in [self.copied, self.whole] {
            self.read(d, usize::MAX).await;
        }
        self.nothing_lost("reading").await;
        let all: BTreeSet<String> = self.held.iter().flatten().cloned().collect();
        // The days each device repaired on.
        let mut repairs = vec![Vec::new(); self.account.devices.len()];
        for day in 0..22 {
            self.day();
            for d in self.members() {
                let uploads = self.session(d).await;
                if !self.core(d).compacts(INBOX) && uploads > 0 {
                    repairs[d].push(day);
                }
            }
            self.nothing_lost("a day of ticks").await;
        }
        assert!(self.days < 30, "a silent device is forgotten after that");
        for d in self.members() {
            self.has(d, &all).await;
        }
        // Last, so that a failure here says that no edit was lost. A device may
        // learn of the fork late, and adds its side then.
        for days in &repairs {
            let settled = days.len() <= 4 && days.last().is_none_or(|day| *day < 17);
            assert!(settled, "each repaired on {repairs:?}");
        }
        (self, all)
    }

    /// A device that joins now and gets nothing but the pin has every edit in
    /// `all`, so none depends on what the relay still keeps.
    async fn pin_brings(&mut self, all: &BTreeSet<String>) {
        let pinned = self.relay.lock().pinned.clone();
        self.pair().await;
        let new = self.account.devices.len() - 1;
        if let Some(pinned) = pinned {
            self.core(new).apply_stream_snapshot(&pinned).unwrap();
        }
        self.has(new, all).await;
    }

    /// Take `steps`, in none of which a member loses an edit it held.
    async fn weather(mut self, steps: &[Step]) -> Self {
        for step in steps {
            self.step(*step).await;
            self.nothing_lost(&format!("{step:?}")).await;
        }
        self
    }
}

/// Run `steps` in an account with the founder's id at `place`, and then let it
/// settle. The pin alone then brings a device that joins every edit.
async fn weathers(place: Option<usize>, steps: &[Step]) {
    weathers_in(Storm::new(place).await, steps).await;
}

async fn weathers_in(storm: Storm, steps: &[Step]) {
    let (mut storm, all) = storm.weather(steps).await.settle().await;
    storm.pin_brings(&all).await;
}

/// #1607: the compactor lacks two digests the relay evicted, and every edit is
/// in place. It can write no record above that gap, and has acknowledged each
/// edit. Another member writes the record.
#[tokio::test]
async fn a_compactor_that_lacks_only_digests_leaves_the_pin_whole() {
    weathers(None, &[Step::Write(0), Step::Evict(0), Step::Outage(0)]).await;
}

/// #1604: the device that joins has none of the copied device's ops and hears of
/// its fork from no op and no digest, but from a record it catches up from, which
/// one with the other side pinned. The pin it repairs after that is of its own
/// side again and shows no fork.
const LEARNS_OF_THE_FORK_FROM_A_RECORD: [Step; 14] = [
    Step::WriteOther,
    Step::Read(1, 5),
    Step::Pair,
    Step::Write(3),
    Step::Write(0),
    Step::Tick(1, 10),
    Step::Write(1),
    Step::Read(4, 1),
    Step::PinUnread(3),
    Step::Write(5),
    Step::Write(5),
    Step::Tick(3, 7),
    Step::Tick(2, u32::MAX),
    Step::Read(1, 5),
];

/// The founder's place among the ids with which [`LEARNS_OF_THE_FORK_FROM_A_RECORD`]
/// is that: the compactor has one side of the fork, and the founder the other.
const FOUNDER_WITH_THE_OTHER_SIDE: Option<usize> = Some(2);

/// #1604: a compactor of `core-v0.2.0` reads no pin, and takes the other side out
/// again with its own record of each day. The device that learned of the fork
/// from a record puts it back eight times and then once a week, and not each day for good.
#[tokio::test]
async fn a_device_that_joined_answers_an_older_compactor_once_a_week() {
    let storm = Storm::new(FOUNDER_WITH_THE_OTHER_SIDE).await;
    let mut storm = storm.weather(&LEARNS_OF_THE_FORK_FROM_A_RECORD).await;
    let (older, joined) = (0, 4);
    let all: BTreeSet<String> = storm.held.iter().flatten().cloned().collect();
    let mut days = Vec::new();
    for day in 0..22 {
        storm.day();
        storm.read(older, usize::MAX).await;
        storm.compact(older);
        assert!(storm.core(older).compacts(INBOX));
        storm.relay.lock().pinned = Some(record_of(storm.core(older), INBOX));
        // The founder adds its side on the seventh day. The others are away then.
        if day < 7 {
            for d in [storm.whole, storm.copied] {
                storm.session(d).await;
            }
        }
        if storm.session(joined).await > 0 {
            days.push(day);
        }
        storm.nothing_lost("a day of the older compactor").await;
    }
    storm.has(joined, &all).await;
    assert_eq!(days, [7, 8, 9, 10, 11, 12, 13, 14, 15, 21]);
}

/// A device joins from a record with one side of a fork. The next record has both, and
/// states the same places as the first, so its frontier says that it adds nothing.
#[tokio::test]
async fn a_device_that_joined_gets_the_side_a_later_record_adds() {
    let steps = [
        Step::WriteOther,
        Step::WriteOther,
        Step::Read(2, 1),
        Step::WriteOther,
        Step::Tick(2, u32::MAX),
        Step::Outage(0),
        Step::Write(0),
        Step::Write(2),
        Step::Pair,
    ];
    weathers(Some(1), &steps).await;
}

/// Orders a change to this code could break first, whatever the generator finds.
#[tokio::test]
async fn known_storms_settle() {
    use self::Step::{
        Day, Evict, Forge, Outage, Pair, PinUnread, Read, Restart, Tick, Write, WriteOther,
    };
    const GO: u32 = u32::MAX;
    for steps in [
        &[Write(2), Forge(1), Pair, Write(1), Read(3, 9), Tick(2, GO)][..],
        &[
            Write(1),
            WriteOther,
            Read(0, 9),
            Evict(2),
            PinUnread(0),
            Tick(2, GO),
        ],
        &[
            Write(2),
            Evict(0),
            Write(2),
            Read(0, 9),
            PinUnread(1),
            Outage(2),
        ],
        &[
            WriteOther,
            Forge(2),
            Day,
            Tick(2, 3),
            Restart(2),
            Tick(2, 1),
            Pair,
        ],
        &[
            Write(2),
            Forge(3),
            Pair,
            Restart(3),
            Forge(0),
            Tick(3, 4),
            Tick(3, GO),
        ],
        // #1607: a device joins while the compactor lacks evicted digests, and
        // has only the pin to get the last edit from.
        &[Outage(0), Read(0, 2), Evict(3), Write(1), Pair],
    ] {
        weathers(None, steps).await;
    }
    weathers(
        FOUNDER_WITH_THE_OTHER_SIDE,
        &LEARNS_OF_THE_FORK_FROM_A_RECORD,
    )
    .await;
}

mod orders {
    use super::{weathers, Step};
    use proptest::prelude::*;

    fn step() -> impl Strategy<Value = Step> {
        let device = || 0..6_usize;
        prop_oneof![
            4 => device().prop_map(Step::Write),
            2 => Just(Step::WriteOther),
            3 => (device(), 1..6_usize).prop_map(|(d, n)| Step::Read(d, n)),
            1 => device().prop_map(Step::Evict),
            2 => device().prop_map(Step::PinUnread),
            2 => (0..4_usize).prop_map(Step::Forge),
            4 => (device(), prop_oneof![0..12_u32, Just(u32::MAX)])
                .prop_map(|(d, calls)| Step::Tick(d, calls)),
            1 => device().prop_map(Step::Restart),
            1 => Just(Step::Pair),
            1 => device().prop_map(Step::Outage),
            1 => Just(Step::Day),
        ]
    }

    /// Any order of steps, of which few enough make a day pass, or a device
    /// join, that the devices still know each other at the end.
    pub(super) fn storm() -> impl Strategy<Value = Vec<Step>> {
        proptest::collection::vec(step(), 1..24).prop_map(|mut steps| {
            let (mut days, mut pairs) = (0, 0);
            steps.retain(|step| match step {
                Step::Day | Step::Outage(_) => {
                    days += 1;
                    days <= 6
                }
                Step::Pair => {
                    pairs += 1;
                    pairs <= 2
                }
                _ => true,
            });
            steps
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: sunrise_test_seed::proptest_cases(8),
            failure_persistence: Some(Box::new(
                proptest::test_runner::FileFailurePersistence::Direct(
                    "proptest-regressions/tests/repair_storm.txt",
                ),
            )),
            rng_seed: sunrise_test_seed::proptest_rng_seed(),
            ..ProptestConfig::default()
        })]

        /// No op a member holds is ever lost, repairs settle, and what they
        /// upload stays bounded.
        #[test]
        fn any_storm_settles(steps in storm()) {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(weathers(None, &steps));
        }
    }
}
