//! A stream snapshot and a compaction crossing two builds: one build folds its
//! log and publishes the record, and a device of the other build, away past
//! what the relay kept, catches up from it (ADR-0059, ADR-0068).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ciborium::Value;
use sunrise_core::{Clock, Core, CoreConfig, SystemClock, SystemRng};
use sunrise_crypto::keys::StreamKey;
use sunrise_crypto::{decode_envelope, open_envelope_unverified};
use sunrise_domain::INBOX_STREAM_BYTES;
use sunrise_id::{EntityKind, EntityRef};
use sunrise_server::metrics::Metrics;
use sunrise_server::relay::RingCaps;
use sunrise_server::relay_log::{account_key, DurableCaps};
use sunrise_server::store::MetadataStore;
use sunrise_server::ServerConfig;
use sunrise_sync::{SseTransport, Transport};
use sunrise_wire_protocol::{decode_frame, OpBatchPayload};
use tokio::task::JoinHandle;

use super::baseline::BaselineReplica;
use super::events::{take_head_events, LoggedEvent};
use super::projection::{project, Field};
use super::replica::{Closed, HeadReplica, Replica};
use super::step::{Mode, Side};
use super::{open_pair, reopen, Pair, POLL};

/// How long any one wait may take.
const TIMEOUT: Duration = Duration::from_secs(60);

/// How often a wait samples both sides for what it prints if it times out.
const SAMPLE: Duration = Duration::from_secs(1);

/// Ciphertext the relay keeps per channel: a handful of task frames.
const KEPT_BYTES: u64 = 12 * 1024;

/// Tasks written while the other device is away, far past [`KEPT_BYTES`].
const WRITTEN_AWAY: usize = 40;

/// How many of them go to the relay at most in one batch.
const BATCH: usize = 5;

/// Run the leg with `compactor`'s build writing the snapshot and the other
/// side's build applying it, then an edit on each side to a different field of
/// one task. Returns the baseline's commit, or `None` in the control run.
///
/// With `leaps`, B first skips places of its own ([`leap`]), so that the record
/// goes on past a gap in B's log that A holds an op above (ADR-0086 §9).
///
/// # Panics
/// When either side cannot catch up, loses a task or a field, logs an op as
/// corruption, or did not need the snapshot after all.
pub async fn snapshot_crossing(mode: &Mode, compactor: Side, leaps: bool) -> Option<String> {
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
    let device_b = b.device_id();
    let keys = inbox_keys(&b);
    let mut pair = Two {
        a,
        b: Box::new(HeadReplica(b)),
        tasks: Vec::new(),
        compactor,
        metrics,
    };
    let inbox = EntityRef::new(EntityKind::Stream, INBOX_STREAM_BYTES);

    pair.wait("both sides to know each other's features", async |pair| {
        pair.a.knows(&[device_b]).await
            && pair.a.holds_field_ops_of(&[device_b]).await
            && pair.b.knows(&[device_a]).await
            && pair.b.holds_field_ops_of(&[device_a]).await
            && pair.drained().await
    })
    .await;
    let shared = pair
        .side(compactor)
        .create_task("before", None, inbox)
        .await
        .expect("create the shared task");
    pair.tasks.push(shared);
    pair.wait("the shared task to reach both", async |pair| {
        pair.equal().await && pair.drained().await
    })
    .await;

    if leaps {
        leap(&mut pair, mode, dir.path(), root, addr, &clock).await;
    }

    // The other side goes away, and the compactor works past what the relay
    // keeps, folds its log and publishes the record.
    let away = match compactor {
        Side::A => Side::B,
        Side::B => Side::A,
    };
    let away_device = match away {
        Side::A => device_a,
        Side::B => device_b,
    };
    nothing_left_behind(&mut pair, away, away_device, store.as_ref(), &keys).await;
    std::mem::replace(pair.side(away), Box::new(Closed))
        .close()
        .await;
    work_and_publish(&mut pair, inbox, addr).await;

    // It returns with the cursors it left with.
    let gaps_before = pair.gaps();
    assert!(
        gaps_before == 0,
        "the compactor missed an op of the side that left\n{}",
        pair.report().await
    );
    *pair.side(away) = come_back(mode, away, dir.path(), root, addr, &clock).await;
    pair.wait("the returning side to catch up", async |pair| {
        pair.equal().await && pair.live().await
    })
    .await;
    assert!(
        pair.gaps() > gaps_before,
        "the relay replayed everything, so no snapshot was needed"
    );

    // Compacted state keeps merging by field, on both builds.
    pair.a
        .set_title(shared, "title from A")
        .await
        .expect("rename on A");
    pair.b
        .set_priority(shared, Some(4))
        .await
        .expect("prioritise on B");
    pair.wait("the last edits to reach both", async |pair| {
        pair.equal().await && pair.holds_both_edits(shared).await
    })
    .await;

    if leaps {
        let record = pair.a.compact().await;
        record.expect("A is past the gap, and writes a record too");
    }
    pair.assert_nothing_corrupt().await;
    pair.a.close().await;
    pair.b.close().await;
    relay.abort();
    baseline_ref
}

/// B restores a snapshot, and the vault that replaced cannot be read, so its next
/// op is 2^20 places up (ADR-0079 §5). Both sides read that op. B waits for nothing
/// before it goes on past the gap, where a device in use waits 37 days.
async fn leap(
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

/// The keys of the Inbox `core` holds. Nothing in these crossings rotates them,
/// and both devices were paired with them.
pub(super) fn inbox_keys(core: &Core) -> Vec<StreamKey> {
    core.held_stream_keys()[&INBOX_STREAM_BYTES]
        .values()
        .map(|key| StreamKey::from_bytes(*key))
        .collect()
}

/// A relay that keeps [`KEPT_BYTES`] per channel and next to nothing in
/// memory, with its registry and its store.
pub(super) async fn forgetful_relay(
) -> (SocketAddr, JoinHandle<()>, Metrics, Arc<dyn MetadataStore>) {
    let mut seen = None;
    let (addr, relay) = crate::spawn_relay_with(ServerConfig::default(), |s| {
        seen = Some((s.metrics.clone(), Arc::clone(&s.store)));
        s.with_ring_caps(RingCaps {
            max_frames: 2,
            max_bytes: usize::MAX,
        })
        .with_durable_caps(DurableCaps {
            max_bytes: KEPT_BYTES,
            max_age_ms: u64::MAX,
        })
    })
    .await;
    let (metrics, store) = seen.expect("the harness runs the tweak");
    (addr, relay, metrics, store)
}

/// Wait until the compactor holds every op the side about to leave has written,
/// the ones no task shows included.
///
/// A device publishes its first digest of the Inbox on the resync tick after it
/// first applies an op there (ADR-0043 §5). One published just before the
/// device closes can miss the compactor, whose own resync drops the stream it
/// would have come on, and be evicted by the forty tasks that follow. Its only
/// other holder is then away, so the compactor is rightly `Degraded`, whatever
/// its tasks say, and stays so unless the returning side is elected to publish
/// (#1530). That is not what this crossing is about, so the digest goes out
/// first and an edit follows it: a replay is in order from the cursor, so the
/// compactor holding the edit holds the digest too. The digest itself is looked
/// for, since any other op of the device's would say nothing about it.
pub(super) async fn nothing_left_behind(
    pair: &mut Two,
    leaving: Side,
    device: [u8; 16],
    store: &dyn MetadataStore,
    keys: &[StreamKey],
) {
    pair.wait("the leaving side's Inbox digest", async |_| {
        relay_holds_digest_of(store, device, keys).await
    })
    .await;
    let shared = pair.tasks[0];
    pair.side(leaving)
        .set_priority(shared, Some(3))
        .await
        .expect("prioritise the shared task");
    pair.wait("the leaving side's last edit", async |pair| {
        pair.equal().await && pair.drained().await && pair.holds(shared, Field::Priority, "3").await
    })
    .await;
}

/// Whether the relay's log of the Inbox holds a stream digest `device` wrote,
/// read under the Inbox's `keys`.
async fn relay_holds_digest_of(
    store: &dyn MetadataStore,
    device: [u8; 16],
    keys: &[StreamKey],
) -> bool {
    let accounts = store.account_summaries().await.expect("the accounts");
    let [account] = accounts.as_slice() else {
        panic!("one account on the relay: {accounts:?}");
    };
    let inbox = (account_key(&account.account_id), INBOX_STREAM_BYTES);
    let (frames, _) = store
        .relay_replay_after(inbox, 0, &HashMap::new())
        .await
        .expect("the relay's log");
    frames.iter().any(|frame| {
        let (_, payload) = decode_frame(&frame.bytes).expect("a stored frame");
        let batch = OpBatchPayload::decode(&payload).expect("a stored batch");
        batch.ops.iter().any(|op| {
            let env = decode_envelope(op).expect("a stored op");
            env.device_id == device
                && keys.iter().any(|key| {
                    open_envelope_unverified(&env, key).is_ok_and(|op| is_stream_digest(&op))
                })
        })
    })
}

/// Whether an opened op is a stream digest: a map of one entry, keyed by the
/// op's kind.
fn is_stream_digest(op: &[u8]) -> bool {
    let op: Value = ciborium::from_reader(op).expect("an op this run wrote");
    op.as_map()
        .and_then(|entries| entries.first())
        .is_some_and(|(kind, _)| kind.as_text() == Some("StreamDigest"))
}

/// Rename the shared task on the compactor, write past what the relay keeps,
/// adding each new task to `pair.tasks`, then compact and wait for the relay to
/// pin the record.
///
/// The outbox drains every [`BATCH`] tasks. A relay always keeps its newest
/// frame, so all forty in one batch would evict nothing the returning side
/// needs, and it would be caught up by replay.
pub(super) async fn work_and_publish(pair: &mut Two, inbox: EntityRef, addr: SocketAddr) {
    let compactor = pair.compactor;
    let shared = pair.tasks[0];
    pair.side(compactor)
        .set_title(shared, "renamed while away")
        .await
        .expect("rename the shared task");
    for n in 0..WRITTEN_AWAY {
        let id = pair
            .side(compactor)
            .create_task(&format!("while away {n}"), Some(2), inbox)
            .await
            .expect("create a task");
        pair.tasks.push(id);
        if (n + 1) % BATCH == 0 {
            pair.wait("the compactor's outbox to drain", async |pair| {
                matches!(pair.side(compactor).status().await, Ok((_, 0)))
            })
            .await;
        }
    }
    let record = pair.side(compactor).compact().await.expect("compact");
    let mut client = SseTransport::connect(&format!("http://{addr}"));
    pair.wait("the relay to pin the record", async |_| {
        let pin = client.snapshot_latest(&INBOX_STREAM_BYTES).await;
        pin.expect("read the pin")
            .is_some_and(|p| p.blob_id == record)
    })
    .await;
}

/// Reopen the side that was away with the build it had.
pub(super) async fn come_back(
    mode: &Mode,
    side: Side,
    dir: &Path,
    root: [u8; 32],
    addr: SocketAddr,
    clock: &Arc<dyn Clock>,
) -> Box<dyn Replica> {
    match (mode, side) {
        (Mode::Baseline(binary), Side::A) => {
            let mut driver = BaselineReplica::spawn(binary).expect("start the baseline driver");
            driver
                .open(&dir.join("a"), &format!("http://{addr}"), root)
                .expect("the baseline reopens its vault");
            Box::new(driver)
        }
        (_, side) => {
            let vault = match side {
                Side::A => "a",
                Side::B => "b",
            };
            let core = reopen(&dir.join(vault), root, addr, clock)
                .await
                .expect("HEAD reopens its vault");
            Box::new(HeadReplica(core))
        }
    }
}

pub(super) struct Two {
    pub(super) a: Box<dyn Replica>,
    pub(super) b: Box<dyn Replica>,
    /// Every task the crossing has made.
    pub(super) tasks: Vec<EntityRef>,
    /// The side that writes the snapshot.
    pub(super) compactor: Side,
    /// The relay's registry.
    pub(super) metrics: Metrics,
}

impl Two {
    fn side(&mut self, side: Side) -> &mut Box<dyn Replica> {
        match side {
            Side::A => &mut self.a,
            Side::B => &mut self.b,
        }
    }

    /// How many times the relay has told a device its cursor predates what is
    /// kept.
    pub(super) fn gaps(&self) -> u64 {
        self.metrics.get("sunrise_relay_cursor_gap_total")
    }

    /// Whether both hold every task, alike in every field.
    pub(super) async fn equal(&mut self) -> bool {
        for task in self.tasks.clone() {
            let a = self.a.task(task).await.as_ref().map(project);
            let b = self.b.task(task).await.as_ref().map(project);
            if a.is_none() || a != b {
                return false;
            }
        }
        true
    }

    /// Panic if either side logged an op as corruption.
    pub(super) async fn assert_nothing_corrupt(&mut self) {
        let mut logged = self.a.take_events().await;
        logged.extend(self.b.take_events().await);
        logged.extend(take_head_events());
        let corrupt: Vec<LoggedEvent> = logged
            .into_iter()
            .filter(LoggedEvent::is_corrupt_op)
            .collect();
        assert!(
            corrupt.is_empty(),
            "an op was classed as corrupt: {corrupt:?}"
        );
    }

    pub(super) async fn drained(&mut self) -> bool {
        matches!(self.a.status().await, Ok((_, 0))) && matches!(self.b.status().await, Ok((_, 0)))
    }

    pub(super) async fn live(&mut self) -> bool {
        let live =
            |s: &Result<(String, u32), String>| matches!(s, Ok((state, 0)) if state == "Live");
        live(&self.a.status().await) && live(&self.b.status().await)
    }

    async fn holds_both_edits(&mut self, task: EntityRef) -> bool {
        self.holds(task, Field::Title, "title from A").await
            && self.holds(task, Field::Priority, "4").await
    }

    /// Whether A holds `value` in `field` of `task`.
    async fn holds(&mut self, task: EntityRef, field: Field, value: &str) -> bool {
        let held = self.a.task(task).await.as_ref().map(project);
        held.is_some_and(|held| held.get(&field) == Some(&Some(value.to_owned())))
    }

    /// Poll `done` until it holds.
    ///
    /// # Panics
    /// After [`TIMEOUT`], with [`Self::report`]: which side was at fault, and
    /// whether it was still moving, cannot be told from the wait alone.
    pub(super) async fn wait(&mut self, what: &str, mut done: impl AsyncFnMut(&mut Self) -> bool) {
        let started = tokio::time::Instant::now();
        let mut seen: Vec<String> = Vec::new();
        let mut sample_at = started + SAMPLE;
        while !done(self).await {
            let now = tokio::time::Instant::now();
            if now >= started + TIMEOUT {
                let report = self.report().await;
                panic!(
                    "timed out waiting for {what}\n{report}\nevery change seen while waiting:\n  {}",
                    seen.join("\n  ")
                );
            }
            if now >= sample_at {
                sample_at = now + SAMPLE;
                let sample = format!(
                    "{} of {} tasks differ, A {:?}, B {:?}, {} gaps",
                    self.differences().await.len(),
                    self.tasks.len(),
                    self.a.status().await,
                    self.b.status().await,
                    self.gaps(),
                );
                if !seen.last().is_some_and(|last| last.ends_with(&sample)) {
                    seen.push(format!("{:?}: {sample}", now - started));
                }
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// Each task the two sides do not hold alike: missing on one, or the
    /// fields that differ as `(field, A, B)`.
    async fn differences(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        for (n, task) in self.tasks.clone().into_iter().enumerate() {
            let a = self.a.task(task).await.as_ref().map(project);
            let b = self.b.task(task).await.as_ref().map(project);
            match (a, b) {
                (Some(a), Some(b)) if a == b => {}
                (Some(a), Some(b)) => {
                    let fields: Vec<_> = Field::ALL
                        .into_iter()
                        .filter(|f| a.get(f) != b.get(f))
                        .map(|f| (f, a.get(&f).cloned(), b.get(&f).cloned()))
                        .collect();
                    out.push(format!("task {n}: {fields:?}"));
                }
                (a, b) => out.push(format!(
                    "task {n}: held by A: {}, held by B: {}",
                    a.is_some(),
                    b.is_some()
                )),
            }
        }
        out
    }

    /// What both sides hold and say, for a wait that timed out. It drains the
    /// captured events, so it is for a run that is about to end.
    pub(super) async fn report(&mut self) -> String {
        let differ = self.differences().await;
        let mut logged = self.a.take_events().await;
        logged.extend(self.b.take_events().await);
        logged.extend(take_head_events());
        let logged: Vec<String> = logged
            .iter()
            .map(|e| {
                let ev = e.ev.as_deref().unwrap_or(&e.message);
                let cause = e.cause.as_deref().unwrap_or_default();
                format!("{} {ev}{} {cause}", e.level, e.detail)
            })
            .collect();
        format!(
            "compactor: {:?}\nA: {}\nB: {}\nrelay gaps reported: {}\n\
             {} of {} tasks differ:\n  {}\nevents:\n  {}",
            self.compactor,
            self.a.status_detail().await,
            self.b.status_detail().await,
            self.gaps(),
            differ.len(),
            self.tasks.len(),
            differ.join("\n  "),
            logged.join("\n  "),
        )
    }
}
