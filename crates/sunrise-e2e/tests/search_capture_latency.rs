//! What a search costs a capture (#1492):
//! `docs/10-cross-cutting/performance-budgets.md` §Search.
//!
//! The capture budget is a commit within 50 ms at p95. Searches run on a
//! read-only connection of their own (`sunrise-core`'s `core/search.rs`), so
//! typing in the search field should not move it. This measures that through
//! the whole core: a device that holds a large vault captures at a steady
//! rate, while another device's ops stream in through a real relay and are
//! applied, and while searches run back to back, each as slow as a search
//! gets: mistyped words, substrings and negations.
//!
//! [`a_search_does_not_push_a_capture_past_its_budget`] is the measurement.
//! It is `#[ignore]`d because a latency bound on a shared runner, inside a
//! parallel test binary, fails on noise, and a debug build's `SQLCipher` is
//! not the one that ships. The nightly `Sync latency` job runs it:
//!
//! ```text
//! cargo test --release -p sunrise-e2e --test search_capture_latency -- --ignored --nocapture
//! ```
//!
//! `SUNRISE_SEARCH_CAPTURE_TASKS` and `SUNRISE_SEARCH_CAPTURE_OPS` narrow a
//! local run.
//!
//! [`the_harness_searches_syncs_and_captures_at_once`] runs in the workspace
//! suite, small, and asserts only that all three happen.

// The percentile lines are this test's report, read off the CI log.
#![allow(clippy::doc_markdown, clippy::print_stdout)]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use sunrise_core::{Clock, Command, Core, Query, QueryResult, SystemClock};
use sunrise_domain::TaskDraft;
use sunrise_e2e::latency::percentile;
use sunrise_e2e::{
    canonical_tasks, open_paired_core, open_synced_core, spawn_relay_unlimited, wait_live,
    wait_pending_zero,
};
use tokio::time::Instant;

/// `docs/10-cross-cutting/performance-budgets.md` §Capture: the commit.
const CAPTURE_P95_BUDGET: Duration = Duration::from_millis(50);

/// The tasks the vault holds before the clock starts.
const DEFAULT_TASKS: usize = 10_000;

/// The captures timed in each half of the measurement.
const DEFAULT_OPS: usize = 300;

/// Shared vault root of the paired devices.
const ROOT: [u8; 32] = [0x5e; 32];

/// The spacing of the captures: far faster than anyone types them.
const CAPTURE_EVERY: Duration = Duration::from_millis(50);

/// The spacing of the other device's commits: a bulk edit arriving.
const FEED_EVERY: Duration = Duration::from_millis(25);

const SETUP_TIMEOUT: Duration = Duration::from_mins(15);

/// Queries that between them reach every index, and none of which a prefix of
/// another answers. `invocie` and `quartely` are corrected through the
/// vocabulary.
const QUERIES: [&str; 6] = [
    "invocie",
    "quartely budget",
    "eport",
    "review -budget state:open",
    "meeting",
    "a",
];

const WORDS: [&str; 16] = [
    "invoice",
    "quarterly",
    "budget",
    "report",
    "review",
    "meeting",
    "passport",
    "garden",
    "dentist",
    "holiday",
    "contract",
    "release",
    "kitchen",
    "insurance",
    "library",
    "station",
];

/// A title of four words, the same for the same `i`.
fn title(i: usize) -> String {
    let word = |salt: usize| WORDS[(i / salt + i * salt) % WORDS.len()];
    format!("{} {} {} {} {i}", word(1), word(3), word(7), word(11))
}

fn capture(title: String) -> Command {
    Command::CreateTask(TaskDraft {
        title,
        ..Default::default()
    })
}

/// What one run measured.
struct Report {
    /// Capture commits with no search running, ascending.
    alone: Vec<Duration>,
    /// Capture commits with searches running back to back, ascending.
    beside_searches: Vec<Duration>,
    /// Searches answered during the second half, each ascending.
    searches: Vec<Duration>,
    /// The other device's tasks applied here while the clock ran.
    synced: usize,
}

fn line(what: &str, sorted: &[Duration]) -> String {
    let ms = |p| percentile(sorted, p).as_secs_f64() * 1_000.0;
    format!(
        "search-capture: {what} n={} p50={:.1}ms p95={:.1}ms max={:.1}ms",
        sorted.len(),
        ms(50.0),
        ms(95.0),
        ms(100.0)
    )
}

/// Capture `ops` tasks at a steady rate, timing each `submit`.
async fn time_captures(core: &Core, label: &str, ops: usize) -> Vec<Duration> {
    let mut tick = tokio::time::interval(CAPTURE_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut took = Vec::with_capacity(ops);
    for i in 0..ops {
        tick.tick().await;
        let at = Instant::now();
        core.submit(capture(format!("{label} {i}")))
            .await
            .expect("capture");
        took.push(at.elapsed());
    }
    took.sort_unstable();
    took
}

/// Search back to back until `stop`, timing each answer.
async fn search_until(core: Arc<Core>, stop: Arc<AtomicBool>) -> Vec<Duration> {
    let clock = SystemClock;
    let mut took = Vec::new();
    for text in QUERIES.iter().cycle() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let at = Instant::now();
        let answer = core
            .query(Query::SearchGrouped {
                text: (*text).to_owned(),
                now_ms: clock.now_ms(),
                prefix: true,
                per_group: None,
            })
            .await
            .expect("search");
        took.push(at.elapsed());
        assert!(matches!(answer, QueryResult::Search(_)));
        // The answer comes back without ever waiting, so say so to the
        // runtime.
        tokio::task::yield_now().await;
    }
    took.sort_unstable();
    took
}

async fn measure(tasks: usize, ops: usize) -> Report {
    let (addr, relay) = spawn_relay_unlimited().await;
    let dir_a = tempfile::tempdir().expect("tempdir");
    let dir_b = tempfile::tempdir().expect("tempdir");
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);

    let a = open_synced_core(dir_a.path(), ROOT, addr, clock.clone()).await;
    for i in 0..tasks {
        a.submit(capture(title(i))).await.expect("seed");
    }
    wait_live(&a, SETUP_TIMEOUT).await;
    wait_pending_zero(&a, SETUP_TIMEOUT).await;
    let b = open_paired_core(dir_b.path(), &a, addr, clock).await;
    wait_live(&b, SETUP_TIMEOUT).await;

    // The other device commits for as long as the clock runs.
    let stop = Arc::new(AtomicBool::new(false));
    let sent = Arc::new(AtomicUsize::new(0));
    let feed = tokio::spawn({
        let (b, stop, sent) = (Arc::clone(&b), Arc::clone(&stop), Arc::clone(&sent));
        async move {
            let mut tick = tokio::time::interval(FEED_EVERY);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            while !stop.load(Ordering::Relaxed) {
                tick.tick().await;
                let i = sent.fetch_add(1, Ordering::Relaxed);
                b.submit(capture(format!("from the other device {i}")))
                    .await
                    .expect("feed");
            }
        }
    });

    let alone = time_captures(&a, "captured alone", ops).await;
    let searching = tokio::spawn(search_until(Arc::clone(&a), Arc::clone(&stop)));
    let beside_searches = time_captures(&a, "captured beside searches", ops).await;
    let synced = canonical_tasks(&a)
        .await
        .iter()
        .filter(|t| t.title.starts_with("from the other device"))
        .count();
    stop.store(true, Ordering::Relaxed);
    let searches = searching.await.expect("searches");
    feed.await.expect("feed");

    a.shutdown().await;
    b.shutdown().await;
    relay.abort();
    Report {
        alone,
        beside_searches,
        searches,
        synced,
    }
}

fn from_env(name: &str, default: usize) -> usize {
    std::env::var(name).map_or(default, |raw| {
        raw.trim()
            .parse()
            .unwrap_or_else(|_| panic!("{name} is a positive integer"))
    })
}

/// The capture budget holds while searches and a sync run.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore = "a release-build measurement; run by the nightly Sync latency job"]
async fn a_search_does_not_push_a_capture_past_its_budget() {
    let tasks = from_env("SUNRISE_SEARCH_CAPTURE_TASKS", DEFAULT_TASKS);
    let ops = from_env("SUNRISE_SEARCH_CAPTURE_OPS", DEFAULT_OPS);
    let r = measure(tasks, ops).await;
    println!("search-capture: tasks={tasks} synced={}", r.synced);
    println!("{}", line("captures alone", &r.alone));
    println!("{}", line("captures beside searches", &r.beside_searches));
    println!("{}", line("searches", &r.searches));
    assert!(r.synced > 0, "nothing synced while the clock ran");
    assert!(!r.searches.is_empty(), "nothing searched");
    let p95 = percentile(&r.beside_searches, 95.0);
    assert!(
        p95 <= CAPTURE_P95_BUDGET,
        "p95 of a capture beside searches is {p95:?}, over {CAPTURE_P95_BUDGET:?}"
    );
}

/// The harness itself: captures commit, searches answer and the other
/// device's ops arrive, all in one run. No bound on any time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_harness_searches_syncs_and_captures_at_once() {
    let r = measure(60, 20).await;
    assert_eq!(r.alone.len(), 20);
    assert_eq!(r.beside_searches.len(), 20);
    assert!(!r.searches.is_empty(), "nothing searched");
    assert!(r.synced > 0, "nothing synced while the clock ran");
}
