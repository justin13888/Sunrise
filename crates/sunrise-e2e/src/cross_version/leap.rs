//! A record that goes on past a gap in a device's log (ADR-0086 §9), written by
//! `HEAD` and read by either build.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use sunrise_core::{Clock, CompactionPolicy, Core, CoreConfig, SystemClock, SystemRng};
use sunrise_crypto::VaultRootKey;
use sunrise_domain::INBOX_STREAM_BYTES;
use sunrise_id::{EntityKind, EntityRef};
use sunrise_storage::Db;
use sunrise_sync::{SseTransport, Transport as _};

use super::events::take_head_events;
use super::repair::wait_pin;
use super::replica::{Applied, Closed, HeadReplica, Replica as _};
use super::snapshot::{
    come_back, forgetful_relay, inbox_keys, nothing_left_behind, work_and_publish, Two,
};
use super::step::{Mode, Side};
use super::{open_pair, reopen, Pair};

/// B restores a snapshot, and the vault that replaced cannot be read, so its next
/// op is 2^20 places up (ADR-0079 §5). Both sides read that op. B waits for nothing
/// before it goes on past the gap, where a device in use waits 37 days.
pub(super) async fn leap(
    pair: &mut Two,
    mode: &Mode,
    dir: &Path,
    root: [u8; 32],
    addr: SocketAddr,
    clock: &Arc<dyn Clock>,
) {
    std::mem::replace(&mut pair.b, Box::new(Closed))
        .close()
        .await;
    let core = reopen(&dir.join("b"), root, addr, clock)
        .await
        .expect("B reopens its vault");
    let snapshot = core.create_snapshot().expect("a snapshot of B");
    core.shutdown().await;
    drop(core);
    let cfg = CoreConfig::with_clock(
        dir.join("b"),
        "0.0.0+leap",
        Arc::clone(clock),
        Arc::new(SystemRng),
    );
    let replaced = Core::restore_snapshot(&cfg, &snapshot.id)
        .expect("restore")
        .expect("a vault was replaced");
    std::fs::write(&replaced, b"not a vault").expect("spoil what was replaced");
    pair.b = come_back(mode, Side::B, dir, root, addr, clock).await;
    let inbox = EntityRef::new(EntityKind::Stream, INBOX_STREAM_BYTES);
    let above = pair.b.create_task("above the gap", None, inbox).await;
    pair.tasks.push(above.expect("create a task on B"));
    pair.wait("the op above the gap to reach both", async |pair| {
        pair.equal().await && pair.drained().await
    })
    .await;
    pair.b.passes_gaps();
}

/// An op from inside a gap reaches A after A read a record that goes past the gap.
/// C, a third device, writes it offline and then one more, and the others get only
/// the second at first. `core-v0.2.0` drops the late op, and has the edit once `HEAD`
/// opens its vault and somebody writes in the Stream the next day. Returns the baseline's
/// commit, or `None` in the control run.
///
/// # Panics
/// When A ends without the edit, or an op is logged as corruption.
pub async fn late_op_crossing(mode: &Mode) -> Option<String> {
    let dir = tempfile::tempdir().expect("tempdir");
    let (addr, relay, metrics, store) = forgetful_relay().await;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let _ = take_head_events();
    let Pair {
        a,
        baseline_ref,
        b,
        device_a,
        root,
    } = open_pair(mode, dir.path(), addr, &clock)
        .await
        .unwrap_or_else(|(_, refusal)| panic!("the account did not open: {refusal:?}"));
    let dir_c = dir.path().join("c");
    let c = crate::open_paired_core(&dir_c, &b, addr, Arc::clone(&clock)).await;
    let device_c = c.device_id();
    let keys = inbox_keys(&b);
    let mut pair = Two {
        a,
        b: Box::new(HeadReplica(b)),
        tasks: Vec::new(),
        compactor: Side::B,
        metrics,
    };
    let inbox = EntityRef::new(EntityKind::Stream, INBOX_STREAM_BYTES);
    pair.wait("A and B to know C", async |pair| {
        pair.a.knows(&[device_c]).await && pair.b.knows(&[device_c]).await
    })
    .await;
    let first = HeadReplica(Arc::clone(&c))
        .create_task("first of C", None, inbox)
        .await;
    pair.tasks.push(first.expect("create a task on C"));
    pair.wait("the first of C to reach both", async |pair| {
        pair.equal().await && pair.drained().await
    })
    .await;
    Box::new(HeadReplica(c)).close().await;

    let before = ops_of(&dir_c, root, device_c).len();
    let late = writes_offline(&dir_c, root, addr, &clock, "late").await;
    let with_late = ops_of(&dir_c, root, device_c);
    let above = writes_offline(&dir_c, root, addr, &clock, "above").await;
    let all = ops_of(&dir_c, root, device_c);
    let (late_ops, above_ops) = (&with_late[before..], &all[with_late.len()..]);
    for op in above_ops {
        assert_eq!(pair.a.apply_remote(op).await, Applied::Accepted);
        assert_eq!(pair.b.apply_remote(op).await, Applied::Accepted);
    }
    pair.tasks.push(above);

    nothing_left_behind(&mut pair, Side::A, device_a, store.as_ref(), &keys).await;
    std::mem::replace(&mut pair.a, Box::new(Closed))
        .close()
        .await;
    pair.b.passes_gaps();
    work_and_publish(&mut pair, inbox, addr).await;
    pair.a = come_back(mode, Side::A, dir.path(), root, addr, &clock).await;
    pair.wait("A to catch up", async |pair| {
        pair.equal().await && pair.live().await
    })
    .await;

    for op in late_ops {
        assert_eq!(pair.a.apply_remote(op).await, Applied::Accepted);
    }
    let taken = pair.a.task(late).await.is_some();
    assert_eq!(taken, matches!(mode, Mode::HeadOnly), "who drops it");

    // C is back, and sends what it wrote.
    let c = reopen(&dir_c, root, addr, &clock)
        .await
        .expect("C reopens its vault");
    pair.wait("the late op to reach B", async |pair| {
        pair.b.task(late).await.is_some()
    })
    .await;
    pair.tasks.push(late);

    update_a(&mut pair, c, dir.path(), root, addr).await;
    pair.assert_nothing_corrupt().await;
    pair.a.close().await;
    pair.b.close().await;
    relay.abort();
    baseline_ref
}

/// `HEAD` opens A's vault, which dropped an op, and has its edit from the pin once
/// somebody writes the day after. `c` holds the op, and is closed at the end.
async fn update_a(pair: &mut Two, c: Arc<Core>, dir: &Path, root: [u8; 32], addr: SocketAddr) {
    // The pin was last A's own where that is the compactor, so B's or C's comes once
    // A is gone.
    std::mem::replace(&mut pair.a, Box::new(Closed))
        .close()
        .await;
    let mut client = SseTransport::connect(&format!("http://{addr}"));
    let before = client.snapshot_latest(&INBOX_STREAM_BYTES).await;
    let before = before.expect("read the pin").map(|pin| pin.blob_id);
    pair.b.compact().await.expect("B writes its record");
    wait_pin(&mut client, "a record after the late op", |pin| {
        pin != before
    })
    .await;
    // C has another chain of its own log than A. A digest of C says so, and a device
    // publishes one a day where somebody wrote.
    Box::new(HeadReplica(c)).close().await;
    std::mem::replace(&mut pair.b, Box::new(Closed))
        .close()
        .await;
    let next_day: Arc<dyn Clock> = Arc::new(NextDay);
    let c = reopen(&dir.join("c"), root, addr, &next_day)
        .await
        .expect("C reopens its vault");
    pair.b = come_back(&Mode::HeadOnly, Side::B, dir, root, addr, &next_day).await;
    let a = reopen(&dir.join("a"), root, addr, &next_day)
        .await
        .expect("HEAD opens the vault of A");
    // A device that learns of a fork looks at the pin within a day.
    a.set_compaction_policy(CompactionPolicy {
        repair_every_ms: 0,
        ..CompactionPolicy::default()
    });
    pair.a = Box::new(HeadReplica(a));
    let inbox = EntityRef::new(EntityKind::Stream, INBOX_STREAM_BYTES);
    let next = pair.b.create_task("next", None, inbox).await;
    pair.tasks.push(next.expect("create a task on B"));
    pair.wait("A to have the edit it dropped", async |pair| {
        pair.equal().await && pair.live().await
    })
    .await;
    Box::new(HeadReplica(c)).close().await;
}

/// The system's clock, a day and an hour on.
#[derive(Debug)]
struct NextDay;

impl Clock for NextDay {
    fn now_ms(&self) -> u64 {
        SystemClock.now_ms() + 25 * 60 * 60 * 1000
    }
}

/// C writes a task called `title` with no relay.
async fn writes_offline(
    dir: &Path,
    root: [u8; 32],
    addr: SocketAddr,
    clock: &Arc<dyn Clock>,
    title: &str,
) -> EntityRef {
    let mut c = HeadReplica(crate::open_core_offline(dir, root, addr, Arc::clone(clock)).await);
    let inbox = EntityRef::new(EntityKind::Stream, INBOX_STREAM_BYTES);
    let task = c.create_task(title, None, inbox).await;
    Box::new(c).close().await;
    task.expect("create a task on C")
}

/// The ops of `device` in the Inbox, as its closed vault in `dir` has them.
fn ops_of(dir: &Path, root: [u8; 32], device: [u8; 16]) -> Vec<Vec<u8>> {
    let root = VaultRootKey::from_bytes(root);
    let db = Db::open(&dir.join("vault.db"), &root).expect("C's vault");
    let mut ops = db
        .conn()
        .prepare("SELECT envelope FROM ops WHERE stream_id = ?1 AND device_id = ?2 ORDER BY seq")
        .expect("read C's ops");
    let rows = ops.query_map([&INBOX_STREAM_BYTES[..], &device[..]], |r| r.get(0));
    rows.expect("read C's ops")
        .collect::<Result<_, _>>()
        .expect("read C's ops")
}
