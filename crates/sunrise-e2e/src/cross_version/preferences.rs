//! A snoozed notification crossing two builds: the newer one writes it as a
//! preference the older one has never heard of, which has to keep it through
//! its own preference writes, its compaction and its upgrade (ADR-0085 §3).

use std::sync::Arc;
use std::time::Duration;

use sunrise_core::{Clock, Core, Query, QueryResult, SystemClock};
use sunrise_domain::notify_catalog::NotificationKind;
use sunrise_domain::{PrefValue, Snooze, SnoozeKey, Weekday, INBOX_STREAM_BYTES};
use sunrise_id::{EntityKind, EntityRef};

use super::events::{take_head_events, LoggedEvent};
use super::replica::{HeadReplica, Replica};
use super::step::Mode;
use super::{open_pair, reopen, Pair, POLL};

/// How long any one wait may take.
const TIMEOUT: Duration = Duration::from_secs(60);

/// A preference both builds know, for A to write beside the snooze.
const KNOWN: &str = "week_start";

/// Snooze a deadline and a task's reminder on B, let A take both, write a preference of its own and
/// compact, then upgrade A. Returns the baseline's commit, or `None` in the
/// control run.
///
/// # Panics
/// When either side loses the snooze, A's own write does not reach B, or an op
/// is logged as corruption.
pub async fn snooze_crossing(mode: &Mode) -> Option<String> {
    let dir = tempfile::tempdir().expect("tempdir");
    let (addr, relay) = crate::spawn_relay().await;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let _ = take_head_events();
    let Pair {
        mut a,
        baseline_ref,
        b,
        device_a,
        root,
    } = open_pair(mode, dir.path(), addr, &clock)
        .await
        .unwrap_or_else(|(_, refusal)| panic!("the account did not open: {refusal:?}"));
    let device_b = b.device_id();
    let mut head = HeadReplica(Arc::clone(&b));
    wait("both sides to know each other's features", async || {
        a.knows(&[device_b]).await
            && a.holds_field_ops_of(&[device_b]).await
            && head.knows(&[device_a]).await
            && head.holds_field_ops_of(&[device_a]).await
    })
    .await;

    let inbox = EntityRef::new(EntityKind::Stream, INBOX_STREAM_BYTES);
    let task = head.create_task("due", None, inbox).await.expect("a task");
    let keys = [NotificationKind::Deadline, NotificationKind::TaskReminder].map(|kind| SnoozeKey {
        kind,
        entity: Some(task),
    });
    let snooze = Snooze {
        of: "2026-03-02T09:00:00".to_owned(),
        until_ms: 1_772_445_600_000,
    };
    let value = PrefValue::Snooze {
        of: snooze.of.clone(),
        until_ms: snooze.until_ms,
    };
    for key in keys {
        head.set_preference(&key.key(), value.clone())
            .await
            .expect("snooze on B");
    }
    // Written after the snoozes and into the same key domain, so A holding it
    // holds them.
    let after = head.create_task("after", None, inbox).await.expect("task");
    wait("the snooze to reach A", async || {
        a.task(after).await.is_some()
    })
    .await;

    let monday = PrefValue::Weekday(Weekday::Mo);
    a.set_preference(KNOWN, monday.clone())
        .await
        .expect("a preference on A");
    wait("A's preference to reach B", async || {
        resolved(&b, KNOWN).await == Some(monday.clone())
    })
    .await;
    let expected = keys.map(|key| (key, snooze.clone())).into();
    assert_eq!(b.snoozes().expect("B's snoozes"), expected);

    a.compact().await.expect("compact A");
    let mut logged = a.take_events().await;
    a.close().await;
    let upgraded = reopen(&dir.path().join("a"), root, addr, &clock)
        .await
        .expect("HEAD opens A's vault");
    assert_eq!(
        upgraded.snoozes().expect("A's snoozes"),
        expected,
        "A lost a snooze"
    );
    assert_eq!(resolved(&upgraded, KNOWN).await, Some(monday));

    logged.extend(take_head_events());
    let corrupt: Vec<&LoggedEvent> = logged.iter().filter(|e| e.is_corrupt_op()).collect();
    assert!(
        corrupt.is_empty(),
        "an op was classed as corrupt: {corrupt:?}"
    );
    upgraded.shutdown().await;
    b.shutdown().await;
    relay.abort();
    baseline_ref
}

/// The vault's value of `key` on a `HEAD` core.
async fn resolved(core: &Core, key: &str) -> Option<PrefValue> {
    let Ok(QueryResult::Preferences(rows)) = core.query(Query::Preferences).await else {
        return None;
    };
    rows.into_iter().find(|r| r.key == key)?.value
}

/// Poll `done` until it holds.
async fn wait(what: &str, mut done: impl AsyncFnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while !done().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(POLL).await;
    }
}
