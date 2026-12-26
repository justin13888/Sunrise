//! A stream snapshot and a compaction crossing two builds: one build folds its
//! log and publishes the record, and a device of the other build, away past
//! what the relay kept, catches up from it (ADR-0059, ADR-0068).

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use sunrise_core::{Clock, SystemClock};
use sunrise_domain::INBOX_STREAM_BYTES;
use sunrise_id::{EntityKind, EntityRef};
use sunrise_server::relay::RingCaps;
use sunrise_server::relay_log::DurableCaps;
use sunrise_server::ServerConfig;
use sunrise_sync::{SseTransport, Transport};

use super::baseline::BaselineReplica;
use super::events::{take_head_events, LoggedEvent};
use super::projection::{project, Field};
use super::replica::{Closed, HeadReplica, Replica};
use super::step::{Mode, Side};
use super::{open_pair, reopen, Pair, POLL};

/// How long any one wait may take.
const TIMEOUT: Duration = Duration::from_secs(60);

/// Ciphertext the relay keeps per channel: a handful of task frames.
const KEPT_BYTES: u64 = 12 * 1024;

/// Tasks written while the other device is away, far past [`KEPT_BYTES`].
const WRITTEN_AWAY: usize = 40;

/// Run the leg with `compactor`'s build writing the snapshot and the other
/// side's build applying it, then an edit on each side to a different field of
/// one task. Returns the baseline's commit, or `None` in the control run.
///
/// # Panics
/// When either side cannot catch up, loses a task or a field, logs an op as
/// corruption, or did not need the snapshot after all.
pub async fn snapshot_crossing(mode: &Mode, compactor: Side) -> Option<String> {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut metrics = None;
    let (addr, relay) = crate::spawn_relay_with(ServerConfig::default(), |s| {
        metrics = Some(s.metrics.clone());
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
    let metrics = metrics.expect("the relay's registry");
    let gaps = || metrics.get("sunrise_relay_cursor_gap_total");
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
    let mut pair = Two {
        a,
        b: Box::new(HeadReplica(b)),
    };
    let inbox = EntityRef::new(EntityKind::Stream, INBOX_STREAM_BYTES);

    wait("both sides to know each other's features", async || {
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
    let mut tasks = vec![shared];
    wait("the shared task to reach both", async || {
        pair.equal(&tasks).await && pair.drained().await
    })
    .await;

    // The other side goes away, and the compactor works past what the relay
    // keeps, folds its log and publishes the record.
    let away = match compactor {
        Side::A => Side::B,
        Side::B => Side::A,
    };
    std::mem::replace(pair.side(away), Box::new(Closed))
        .close()
        .await;
    work_and_publish(pair.side(compactor), &mut tasks, inbox, addr).await;

    // It returns with the cursors it left with.
    let gaps_before = gaps();
    *pair.side(away) = come_back(mode, away, dir.path(), root, addr, &clock).await;
    wait("the returning side to catch up", async || {
        pair.equal(&tasks).await && pair.live().await
    })
    .await;
    assert!(
        gaps() > gaps_before,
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
    wait("the last edits to reach both", async || {
        pair.equal(&tasks).await && pair.holds_both_edits(shared).await
    })
    .await;

    pair.assert_nothing_corrupt().await;
    pair.a.close().await;
    pair.b.close().await;
    relay.abort();
    baseline_ref
}

/// Rename the first of `tasks`, write past what the relay keeps, adding each
/// new task to `tasks`, then compact and wait for the relay to pin the record.
async fn work_and_publish(
    writer: &mut Box<dyn Replica>,
    tasks: &mut Vec<EntityRef>,
    inbox: EntityRef,
    addr: SocketAddr,
) {
    writer
        .set_title(tasks[0], "renamed while away")
        .await
        .expect("rename the shared task");
    for n in 0..WRITTEN_AWAY {
        let id = writer
            .create_task(&format!("while away {n}"), Some(2), inbox)
            .await
            .expect("create a task");
        tasks.push(id);
    }
    wait("the compactor's outbox to drain", async || {
        matches!(writer.status().await, Ok((_, 0)))
    })
    .await;
    let record = writer.compact().await.expect("compact");
    let mut client = SseTransport::connect(&format!("http://{addr}"));
    wait("the relay to pin the record", async || {
        let pin = client.snapshot_latest(&INBOX_STREAM_BYTES).await;
        pin.expect("read the pin")
            .is_some_and(|p| p.blob_id == record)
    })
    .await;
}

/// Reopen the side that was away with the build it had.
async fn come_back(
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

struct Two {
    a: Box<dyn Replica>,
    b: Box<dyn Replica>,
}

impl Two {
    fn side(&mut self, side: Side) -> &mut Box<dyn Replica> {
        match side {
            Side::A => &mut self.a,
            Side::B => &mut self.b,
        }
    }

    /// Whether both hold every task in `tasks`, alike in every field.
    async fn equal(&mut self, tasks: &[EntityRef]) -> bool {
        for task in tasks {
            let a = self.a.task(*task).await.as_ref().map(project);
            let b = self.b.task(*task).await.as_ref().map(project);
            if a.is_none() || a != b {
                return false;
            }
        }
        true
    }

    /// Panic if either side logged an op as corruption.
    async fn assert_nothing_corrupt(&mut self) {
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

    async fn drained(&mut self) -> bool {
        matches!(self.a.status().await, Ok((_, 0))) && matches!(self.b.status().await, Ok((_, 0)))
    }

    async fn live(&mut self) -> bool {
        let live =
            |s: &Result<(String, u32), String>| matches!(s, Ok((state, 0)) if state == "Live");
        live(&self.a.status().await) && live(&self.b.status().await)
    }

    async fn holds_both_edits(&mut self, task: EntityRef) -> bool {
        let Some(held) = self.a.task(task).await.as_ref().map(project) else {
            return false;
        };
        held.get(&Field::Title) == Some(&Some("title from A".to_owned()))
            && held.get(&Field::Priority) == Some(&Some("4".to_owned()))
    }
}

pub(super) async fn wait(what: &str, mut done: impl AsyncFnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while !done().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(POLL).await;
    }
}
