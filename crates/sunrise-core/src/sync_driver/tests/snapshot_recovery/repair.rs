//! A pin that keeps a device behind, and what ends it (#1538).

mod backoff;
mod forks;
mod forks_and_files;
mod gaps;
mod leaps;
mod places;
mod refused;
mod rollback;
mod storm;

use self::forks::titles;
use super::*;
use crate::engine::Reach;
use std::collections::BTreeSet;

/// #1556: a refused pin that only an unread op of the vault-meta stream keeps in
/// place is warned about, since nothing here may ever read that op. One that
/// waits for a replay still to come is not.
#[tokio::test]
async fn a_pin_that_an_unread_vault_meta_op_keeps_is_warned_about() {
    use tracing_subscriber::layer::SubscriberExt as _;
    let (dw, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let core = open_arc(dir.path()).await;
    let writer = behind(&core, dw.path()).await;
    read_meta(&writer, &core).await;
    revoke(&core, &writer).await;
    let theirs = own_inbox_record(&writer).await;
    let huge = writer.reclaimed_snapshot(&theirs, 1, |_, seq, _| *seq = u64::MAX >> 2);
    own_inbox_record(&core).await;
    acknowledged(&core);
    for (meta, said) in [
        (MetaRead::Behind, "sync.snapshot.withheld"),
        (MetaRead::Gapped, "sync.snapshot.withheld"),
        (MetaRead::Unread, "sync.snapshot.blocked"),
    ] {
        let log = EventLog::default();
        let subscriber = tracing_subscriber::registry().with(log.clone());
        let guard = tracing::subscriber::set_default(subscriber);
        let mut publisher = Publisher::new(&core, Some(huge.clone()));
        for _ in 0..3 {
            assert!(!publisher.tick(meta).await, "{meta:?}");
            assert_eq!(publisher.pinned().as_ref(), Some(&huge), "{meta:?}");
        }
        drop(guard);
        let events = log.0.lock().clone();
        let kept: Vec<_> = events
            .iter()
            .filter_map(|e| e.ev.as_deref())
            .filter(|ev| ev.starts_with("sync.snapshot.") && !ev.ends_with(".published"))
            .collect();
        assert_eq!(kept, [said], "once, {meta:?}");
    }
}

const HOUR: u64 = 3_600_000;
const DAY: u64 = 24 * HOUR;
const INBOX: [u8; 16] = sunrise_domain::INBOX_STREAM_BYTES;

/// Devices of one account on one clock, the least id first, which is the
/// compactor of every stream while the others know it. Each has every other's
/// cert, has acknowledged it, and has none of the others' tasks.
struct Account {
    devices: Vec<Arc<Core>>,
    clock: Arc<SetClock>,
    dirs: Vec<tempfile::TempDir>,
    /// The one that can pair and revoke. Ids are drawn, so it is at any place.
    founder: usize,
}

impl Account {
    async fn of(n: u8) -> Self {
        let clock = Arc::new(SetClock(T0.into()));
        let dir = tempfile::tempdir().unwrap();
        let founder = reopened(&clock, dir.path()).await;
        let mut made = vec![(founder, dir)];
        for i in 1..n {
            let dir = tempfile::tempdir().unwrap();
            let paired = behind_as(2 * i + 1, &made[0].0, repair_cfg(&clock, dir.path())).await;
            made.push((Arc::new(paired), dir));
        }
        // The certs, the keys each sends a device whose cert it read, and then a
        // digest from each that acknowledges both.
        for digests in [false, false, true] {
            for (from, _) in &made {
                if digests {
                    from.sync_publish_due_digests();
                }
                for (to, _) in &made {
                    if !Arc::ptr_eq(from, to) {
                        read_meta(from, to).await;
                    }
                }
            }
        }
        for (core, _) in &made {
            acknowledged(core);
        }
        let founder = made[0].0.device_id();
        made.sort_by_key(|(core, _)| core.device_id());
        // The compactor acknowledges those digests, as with the next edit, so
        // what is left of joining is not what a test counts requests for.
        made[0].0.publish_digest(META_STREAM);
        for (to, _) in &made[1..] {
            read_meta(&made[0].0, to).await;
        }
        acknowledged(&made[0].0);
        let founder = made.iter().position(|(c, _)| c.device_id() == founder);
        let (devices, dirs) = made.into_iter().unzip();
        Self {
            devices,
            clock,
            dirs,
            founder: founder.unwrap(),
        }
    }

    /// The process of device `i` ends, and starts again.
    async fn restart(&mut self, i: usize) {
        self.stop(i).await;
        self.start(i).await;
    }

    /// Its vault is free once nothing holds the core any more.
    async fn stop(&mut self, i: usize) {
        let core = self.devices.remove(i);
        core.shutdown().await;
        assert_eq!(Arc::strong_count(&core), 1, "nothing else holds device {i}");
    }

    async fn start(&mut self, i: usize) {
        let core = reopened(&self.clock, self.dirs[i].path()).await;
        self.devices.insert(i, core);
    }

    /// Another process that is device `i` too, from a copy of its vault as it
    /// stands. What the two write from now on is one device's history twice.
    async fn fork(&mut self, i: usize) -> (Arc<Core>, tempfile::TempDir) {
        self.stop(i).await;
        let dir = tempfile::tempdir().unwrap();
        copy_dir(self.dirs[i].path(), dir.path());
        self.start(i).await;
        (reopened(&self.clock, dir.path()).await, dir)
    }

    fn pass(&self, ms: u64) {
        self.clock.set(self.clock.now_ms() + ms);
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

fn repair_cfg(clock: &Arc<SetClock>, dir: &Path) -> CoreConfig {
    let mut cfg = cfg_on(dir, clock.clone());
    let every = Duration::from_millis(100);
    cfg.sync = Some(SyncConfig::new("ws://unused/sync").with_resync_interval(every));
    cfg
}

/// The device whose vault is in `dir`, or a new account's first.
async fn reopened(clock: &Arc<SetClock>, dir: &Path) -> Arc<Core> {
    let root = VaultRootKey::from_bytes(ROOT);
    let unlock = Unlock::DevicePaired { root, paired: None };
    let core = Core::open(repair_cfg(clock, dir), unlock).await;
    Arc::new(core.unwrap())
}

/// `core` writes a task, which reaches the relay. Returns its ops of the Inbox.
async fn write(core: &Core, title: &str) -> Vec<Vec<u8>> {
    let draft = TaskDraft {
        title: title.into(),
        ..Default::default()
    };
    core.submit(Command::CreateTask(draft)).await.unwrap();
    let ops = unsent(core, INBOX);
    acknowledged(core);
    ops
}

async fn read(core: &Core, ops: &[Vec<u8>]) {
    for op in ops {
        core.apply_remote_all(op).await.unwrap();
    }
}

/// `core` publishes the digests it owes, which `to` reads.
async fn digest(core: &Core, to: &Core) {
    core.sync_publish_due_digests();
    let ops = unsent(core, INBOX);
    acknowledged(core);
    read(to, &ops).await;
}

/// A relay that pins the record of an account's compactor, which another device's
/// ops are not in.
async fn relay_lacking(account: &Account) -> Relay {
    write(&account.devices[0], "Its own").await;
    relay_pinning(Some(record_of(&account.devices[0], INBOX)))
}

/// `core`'s record of `stream` as it stands, as `core-v0.2.0` writes the one it
/// pins without reading the one there.
fn record_of(core: &Core, stream: [u8; 16]) -> Vec<u8> {
    core.rewrite_snapshot(stream).unwrap().unwrap().record
}

type Relay = Arc<parking_lot::Mutex<EvictingRelay>>;

fn relay_pinning(pinned: Option<Vec<u8>>) -> Relay {
    Arc::new(parking_lot::Mutex::new(EvictingRelay {
        pinned,
        ..EvictingRelay::default()
    }))
}

/// `core`, publishing to `relay` as a process that has asked it nothing yet.
fn publisher<'a>(core: &'a Core, relay: &Relay) -> Publisher<'a> {
    Publisher {
        core,
        relay: Arc::clone(relay),
        withheld: crate::snapshot_sync::Withheld::new(),
    }
}

impl Publisher<'_> {
    /// What the relay was asked for since the last call: pins read, records
    /// fetched, and records of the Inbox uploaded.
    fn asked(&self) -> (u32, u32, usize) {
        let mut relay = self.relay.lock();
        // A record names its stream first, after the prefix and the key.
        let inbox = |u: &&Vec<u8>| u.get(8..24).is_none_or(|stream| *stream == INBOX);
        let uploads = relay.uploads[relay.counted..].iter().filter(inbox).count();
        relay.counted = relay.uploads.len();
        let (asks, fetches) = (relay.asks, relay.fetches);
        (relay.asks, relay.fetches) = (0, 0);
        (asks, fetches, uploads)
    }
}

/// #1538: the compactor's own record is the stream's pin and lacks ops the relay
/// evicted, as `core-v0.2.0` leaves it. Another device holds them. It puts them
/// back once it has held them for a week, and the compactor, whose session says
/// it is behind, catches up in that session.
#[tokio::test(start_paused = true)]
async fn a_device_that_holds_what_the_compactors_pin_lacks_puts_it_back() {
    let account = Account::of(2).await;
    let (compactor, holder) = (&account.devices[0], &account.devices[1]);
    write(holder, "Evicted").await;
    let evicted = write(holder, "Evicted too").await;
    let evicted = sunrise_crypto::decode_envelope(evicted.last().unwrap()).unwrap();
    write(compactor, "Its own").await;
    let incomplete = record_of(compactor, INBOX);
    let relay = relay_pinning(Some(incomplete.clone()));
    relay.lock().evicted = Some((holder.device_id(), evicted.seq));
    connect(compactor, &relay);
    wait_state(compactor, SyncState::Degraded).await;

    let mut holder = publisher(holder, &relay);
    account.pass(6 * DAY);
    holder.asked();
    assert!(!holder.tick(MetaRead::Whole).await, "not overdue yet");
    assert_eq!(inbox_len(compactor).await, 1);
    let theirs = holder.pinned().unwrap();

    account.pass(2 * DAY);
    assert!(
        holder.tick(MetaRead::Whole).await,
        "it read the compactor's"
    );
    let repaired = holder.pinned();
    assert_covers(
        repaired.as_ref(),
        &[&incomplete, &theirs, &record_of(holder.core, INBOX)],
    );
    wait_state(compactor, SyncState::Live).await;
    assert_eq!(inbox_len(compactor).await, 3);
    assert_eq!(inbox_len(holder.core).await, 3);
    assert_eq!(relay.lock().connects, 1, "in the one session");
    compactor.shutdown().await;
}

/// #1538: two devices in touch ask the relay for nothing and upload nothing,
/// however long they are idle. With the compactor away, the other asks once a
/// day, and uploads once what it wrote has been missing for a week.
#[tokio::test]
async fn a_pin_that_is_not_overdue_costs_nothing() {
    let account = Account::of(2).await;
    let (compactor, other) = (&account.devices[0], &account.devices[1]);
    read(compactor, &write(other, "In touch").await).await;
    read(other, &write(compactor, "In touch too").await).await;
    digest(other, compactor).await;
    digest(compactor, other).await;
    let relay = relay_pinning(Some(record_of(compactor, INBOX)));
    let mut it = publisher(other, &relay);
    for day in 0..12 {
        assert!(!it.tick(MetaRead::Whole).await);
        assert_eq!(it.asked(), (0, 0, 0), "day {day}");
        account.pass(DAY);
    }

    // Written now, and the compactor says nothing more. Its record of today is
    // the pin.
    write(other, "While it is away").await;
    let quiet = |it: &mut Publisher<'_>| assert_eq!(it.asked(), (0, 0, 0));
    for _ in 0..6 {
        account.pass(DAY);
        it.tick(MetaRead::Whole).await;
        quiet(&mut it);
    }
    account.pass(DAY);
    it.tick(MetaRead::Whole).await;
    assert_eq!(it.asked().2, 1, "it is overdue");
    let repaired = it.pinned();
    for _ in 0..3 {
        it.tick(MetaRead::Whole).await;
        quiet(&mut it);
        account.pass(DAY);
        it.tick(MetaRead::Whole).await;
        assert_eq!(it.asked(), (1, 0, 0), "a day later, the pin alone");
    }
    assert_eq!(it.pinned(), repaired);
}

/// #1538: an op counts from when it reached this device or the relay, so one
/// back from an absence does not take what was just synced for overdue.
#[tokio::test]
async fn what_was_just_synced_after_an_absence_is_not_overdue() {
    let account = Account::of(3).await;
    let [compactor, away, author] = &account.devices[..] else {
        unreachable!()
    };
    let relay = relay_pinning(Some(own_inbox_record(compactor).await));
    let theirs = write(author, "Written while it was away").await;
    let draft = TaskDraft {
        title: "Written offline".into(),
        ..Default::default()
    };
    away.submit(Command::CreateTask(draft)).await.unwrap();
    account.pass(14 * DAY);
    read(away, &theirs).await;
    acknowledged(away);
    let mut it = publisher(away, &relay);
    it.tick(MetaRead::Whole).await;
    assert_eq!(it.asked(), (0, 0, 0));
    account.pass(8 * DAY);
    it.tick(MetaRead::Whole).await;
    assert_eq!(it.asked().2, 1);
}

/// #1538: a pin this device may come to read is kept, whatever it lacks. It is
/// looked at once a day, and at once when what it waits for has come.
#[tokio::test]
async fn an_overdue_pin_that_may_be_read_later_is_kept() {
    let account = Account::of(2).await;
    let (compactor, holder) = (&account.devices[0], &account.devices[1]);
    write(holder, "Lacking").await;
    rotate_inbox_key(compactor).await;
    write(compactor, "Under a new key").await;
    let sealed = record_of(compactor, INBOX);
    let (_, newer) = newer_records(compactor, &sealed).swap_remove(0);
    let relay = relay_pinning(Some(newer.clone()));
    let mut it = publisher(holder, &relay);
    account.pass(8 * DAY);
    for (what, pinned) in [("a newer build's", newer), ("no key", sealed.clone())] {
        relay.lock().pinned = Some(pinned.clone());
        account.pass(DAY);
        for _ in 0..3 {
            assert!(!it.tick(MetaRead::Whole).await, "{what}");
            assert_eq!(it.pinned().as_ref(), Some(&pinned), "{what}");
        }
        let (asks, _, uploads) = it.asked();
        assert_eq!((asks, uploads), (2, 0), "one look, {what}");
    }
    let envelopes = compactor.own_ops("key.envelope");
    read(holder, &envelopes).await;
    assert!(it.tick(MetaRead::Whole).await, "the same day");
    assert_covers(it.pinned().as_ref(), &[&sealed, &record_of(holder, INBOX)]);
}

/// #1538: two devices hold different ops the pin lacks. Each adds its own, and
/// then neither publishes again.
#[tokio::test]
async fn two_devices_that_repair_one_pin_settle() {
    let account = Account::of(3).await;
    let [compactor, one, two] = &account.devices[..] else {
        unreachable!()
    };
    write(compactor, "Zero").await;
    write(one, "One").await;
    write(two, "Two").await;
    let records = [compactor, one, two].map(|core| record_of(core, INBOX));
    let relay = relay_pinning(Some(records[0].clone()));
    // The second pins while the first is uploading.
    account.pass(8 * DAY);
    relay.lock().raced[0] = Some(records[2].clone());
    let (mut one, mut two) = (publisher(one, &relay), publisher(two, &relay));
    for _ in 0..2 {
        one.tick(MetaRead::Whole).await;
        two.tick(MetaRead::Whole).await;
    }
    let settled = one.pinned();
    assert_covers(settled.as_ref(), &[&records[1], &records[2]]);
    one.asked();
    for _ in 0..5 {
        account.pass(DAY);
        for it in [&mut one, &mut two] {
            it.tick(MetaRead::Whole).await;
            assert_eq!(it.asked().2, 0);
        }
    }
    assert_eq!(one.pinned(), settled);
}

/// #1557: the compactor replaces the vault-meta pin of a writer that stays
/// revoked, and the edits folded into it go with it. Another device that has
/// them puts them back.
#[tokio::test]
async fn edits_folded_into_a_replaced_refused_pin_come_back_from_a_device_that_has_them() {
    let account = Account::of(3).await;
    let [compactor, writer, holder] = &account.devices[..] else {
        unreachable!()
    };
    make_stream(writer).await;
    let edit = unsent(writer, META_STREAM);
    read(holder, &edit).await;
    acknowledged(writer);
    revoke(compactor, writer).await;
    read_meta(compactor, holder).await;
    acknowledged(holder);
    account.pass(HOUR);
    own_inbox_record(writer).await;
    let theirs = writer.stream_snapshot(META_STREAM).unwrap().unwrap();
    own_inbox_record(compactor).await;
    acknowledged(compactor);
    let relay = relay_pinning(Some(theirs.clone()));
    relay.lock().pins = Some(META_STREAM);
    let mut first = publisher(compactor, &relay);
    first.tick(MetaRead::Gapped).await;
    first.tick(MetaRead::Gapped).await;
    let replaced = first.pinned().unwrap();
    assert!(!crate::engine::covers(&replaced, &theirs), "it is replaced");
    let named = |core: &Arc<Core>| {
        let core = Arc::clone(core);
        async move {
            match core.query(Query::StreamList).await.unwrap() {
                QueryResult::Streams(s) => s.iter().any(|s| s.name == "Later"),
                other => panic!("{other:?}"),
            }
        }
    };
    assert!(!named(compactor).await, "it was never told of the edit");

    account.pass(8 * DAY);
    publisher(holder, &relay).tick(MetaRead::Whole).await;
    assert_covers(relay.lock().pinned.as_ref(), &[&theirs, &replaced]);
    let mut transport = EvictingTransport(Arc::clone(&relay));
    assert_eq!(
        crate::snapshot_sync::recover(
            compactor,
            &mut transport,
            META_STREAM,
            &mut TriedPins::new()
        )
        .await,
        crate::snapshot_sync::Recovery::Applied
    );
    assert!(named(compactor).await);
}

/// One thing that happens in an account.
#[derive(Debug, Clone, Copy)]
enum Step {
    /// A device writes a task.
    Write(usize),
    /// A device reads one op of the others' it lacks.
    Read(usize, usize),
    /// A device of `core-v0.2.0` pins its own record, over whatever is there.
    PinUnread(usize),
    /// A device's session ticks.
    Tick(usize),
    /// A day passes.
    Day,
}

/// An op of the Inbox, of the device at place `by`, which adds the task `title`.
struct Written {
    by: usize,
    seq: u64,
    op: Vec<u8>,
    title: String,
}

/// What each device holds once pinned records have carried all they can, of the
/// tasks in `ops`, where a device starts with `held` and the pin with `carried`.
///
/// A record says of a writer only how far its ops are held without a gap, so a
/// device that holds a later one as well can write none (ADR-0084, limits). It
/// still reads what another pins, and writes again once that closes its gap.
fn what_records_carry(
    ops: &[Written],
    mut held: Vec<BTreeSet<String>>,
    mut carried: BTreeSet<String>,
) -> Vec<BTreeSet<String>> {
    let has_a_gap = |held: &BTreeSet<String>| {
        ops.iter().any(|lacked| {
            !held.contains(&lacked.title)
                && ops.iter().any(|later| {
                    later.by == lacked.by && later.seq > lacked.seq && held.contains(&later.title)
                })
        })
    };
    loop {
        let before = carried.len();
        for held in &mut held {
            held.extend(carried.iter().cloned());
            if !has_a_gap(held) {
                carried.extend(held.iter().cloned());
            }
        }
        if carried.len() == before {
            return held;
        }
    }
}

/// The tasks each of `devices` holds, and how far the relay's pin reaches.
async fn holdings(devices: &[Arc<Core>], relay: &Relay) -> (Vec<BTreeSet<String>>, Reach) {
    let mut held = Vec::new();
    for core in devices {
        held.push(titles(core).await.into_iter().collect());
    }
    let pinned = relay.lock().pinned.clone();
    let reach = pinned.and_then(|pin| crate::engine::snapshot_reach(&pin, &INBOX));
    (held, reach.unwrap_or_default())
}

/// Two weeks in which no op travels but in a pinned record, at the end of which
/// none but the compactor, which writes a record a day, uploads anything.
async fn two_quiet_weeks(
    account: &Account,
    sessions: &mut [Publisher<'_>],
    relay: &Arc<parking_lot::Mutex<EvictingRelay>>,
) {
    let devices = &account.devices;
    for day in 0..14 {
        account.pass(DAY);
        for (d, session) in sessions.iter_mut().enumerate() {
            devices[d].compact_op_log().unwrap();
            acknowledged(&devices[d]);
            session.asked();
            session.tick(MetaRead::Whole).await;
            if d != 0 && day >= 10 {
                assert_eq!(session.asked().2, 0, "device {d} on day {day}");
            }
        }
        for core in devices {
            let mut transport = EvictingTransport(Arc::clone(relay));
            crate::snapshot_sync::recover(core, &mut transport, INBOX, &mut TriedPins::new()).await;
        }
    }
}

/// Run `steps` on three devices, of which none that reads or ticks takes a task
/// from a device or from the pin, and then two quiet weeks. Every device then
/// holds every task that a device without a gap held or the pin had, and what
/// that lets the others pass on. Where that leaves one out, because every device
/// with a missing task has a gap of its own, one device reads the ops it lacks:
/// two weeks later every device holds every task.
async fn settles(steps: &[Step]) {
    const N: usize = 3;
    let account = Account::of(3).await;
    let devices = &account.devices;
    let relay = relay_pinning(None);
    let mut sessions: Vec<_> = devices.iter().map(|core| publisher(core, &relay)).collect();
    let mut ops: Vec<Written> = Vec::new();
    let mut unread: Vec<Vec<usize>> = vec![Vec::new(); N];
    let (mut held, mut reach) = holdings(devices, &relay).await;
    for step in steps {
        match *step {
            Step::Write(by) => {
                let title = format!("Task {}", ops.len() + 1);
                let mut sent = write(&devices[by], &title).await;
                let op = sent.pop().unwrap();
                assert!(sent.is_empty(), "one op a task");
                for (reader, left) in unread.iter_mut().enumerate() {
                    if reader != by {
                        left.push(ops.len());
                    }
                }
                let seq = sunrise_crypto::decode_envelope(&op).unwrap().seq;
                ops.push(Written { by, seq, op, title });
            }
            Step::Read(d, which) => {
                if !unread[d].is_empty() {
                    let at = which % unread[d].len();
                    let op = unread[d].remove(at);
                    read(&devices[d], std::slice::from_ref(&ops[op].op)).await;
                }
            }
            Step::PinUnread(d) => {
                if let Some(own) = devices[d].rewrite_snapshot(INBOX).unwrap() {
                    relay.lock().pinned = Some(own.record);
                }
            }
            Step::Tick(d) => {
                sessions[d].tick(MetaRead::Whole).await;
            }
            Step::Day => account.pass(DAY),
        }
        let after = holdings(devices, &relay).await;
        // Another build's pin is the one thing that may take from what is there.
        if matches!(step, Step::Read(..) | Step::Tick(_)) {
            for (d, (before, after)) in held.iter().zip(&after.0).enumerate() {
                assert!(before.is_subset(after), "{step:?} took from device {d}");
            }
            let kept = |(by, seq): (_, &u64)| after.1.get(by).is_some_and(|now| now >= seq);
            assert!(reach.iter().all(kept), "{step:?} took from the pin");
        }
        (held, reach) = after;
    }

    let all: BTreeSet<String> = ops.iter().map(|op| op.title.clone()).collect();
    let reaches = |op: &&Written| {
        let floor = reach.get(&devices[op.by].device_id());
        floor.is_some_and(|seq| *seq >= op.seq)
    };
    let carried = ops.iter().filter(reaches).map(|op| op.title.clone());
    let expected = what_records_carry(&ops, held, carried.collect());
    two_quiet_weeks(&account, &mut sessions, &relay).await;
    for (d, core) in devices.iter().enumerate() {
        let held: BTreeSet<String> = titles(core).await.into_iter().collect();
        assert_eq!(held, expected[d], "device {d}, of {all:?}");
        let alone = expected.iter().any(|other| !held.is_subset(other));
        let writes = !alone || core.rewrite_snapshot(INBOX).unwrap().is_some();
        assert_eq!(writes, !alone, "device {d} holds what another lacks");
    }

    if let Some(behind) = expected.iter().position(|held| *held != all) {
        for op in &unread[behind] {
            read(&devices[behind], std::slice::from_ref(&ops[*op].op)).await;
        }
        two_quiet_weeks(&account, &mut sessions, &relay).await;
        for (d, core) in devices.iter().enumerate() {
            let held: BTreeSet<String> = titles(core).await.into_iter().collect();
            assert_eq!(held, all, "device {d}, once device {behind} has no gap");
        }
    }
}

/// Orders a change to this code could break first, whatever the generator finds.
#[tokio::test]
async fn known_orders_of_pins_and_repairs_settle() {
    use Step::{Day, PinUnread, Read, Tick, Write};
    for steps in [
        &[Write(1), PinUnread(1), Write(0), PinUnread(0)][..],
        &[Write(1), Write(1), Read(2, 1), Write(2), PinUnread(0)],
        &[Write(2), Tick(2), Day, PinUnread(1), Write(1), Tick(0)],
        // The compactor reads the pin over its own before it replaces it.
        &[Write(0), PinUnread(0), Write(1), PinUnread(1), Tick(0)],
        // Each writer has the other's second task without the first, so neither
        // can write a record, and the third device has nothing to write.
        &[
            Write(0),
            Write(1),
            Write(1),
            Write(0),
            Read(0, 1),
            Read(1, 1),
        ],
        &[],
    ] {
        settles(steps).await;
    }
}

mod orders {
    use super::{settles, Step};
    use proptest::prelude::*;

    fn step() -> impl Strategy<Value = Step> {
        prop_oneof![
            3 => (0..3usize).prop_map(Step::Write),
            3 => (0..3usize, 0..8usize).prop_map(|(d, op)| Step::Read(d, op)),
            2 => (0..3usize).prop_map(Step::PinUnread),
            2 => (0..3usize).prop_map(Step::Tick),
            1 => Just(Step::Day),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: sunrise_test_seed::proptest_cases(12),
            failure_persistence: Some(Box::new(
                proptest::test_runner::FileFailurePersistence::Direct(
                    "proptest-regressions/tests/repair.txt",
                ),
            )),
            rng_seed: sunrise_test_seed::proptest_rng_seed(),
            ..ProptestConfig::default()
        })]

        /// Three devices write, read each other in any order and with gaps,
        /// and pin over each other as `core-v0.2.0` does.
        #[test]
        fn any_order_of_pins_and_repairs_settles(
            steps in proptest::collection::vec(step(), 0..14),
        ) {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(settles(&steps));
        }
    }
}
