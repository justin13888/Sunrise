//! The day a client drew, and whether it has turned since.

use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use sunrise_core::{Clock, Command};
use sunrise_domain::{PrefTarget, PrefValue};

/// A clock the test moves.
#[derive(Debug)]
struct Set(AtomicU64);

impl Clock for Set {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

impl Set {
    fn to(&self, at: &str) {
        self.0.store(ms(at).unsigned_abs(), Ordering::Relaxed);
    }
}

fn ms(at: &str) -> i64 {
    at.parse::<Timestamp>().unwrap().as_millisecond()
}

async fn vault(dir: &std::path::Path, clock: Arc<Set>) -> Core {
    Core::open(
        sunrise_core::CoreConfig::with_clock(
            dir.to_path_buf(),
            "test",
            clock,
            Arc::new(sunrise_core::SystemRng),
        ),
        sunrise_core::Unlock::DevicePaired {
            root: sunrise_crypto::keys::VaultRootKey::from_bytes([4; 32]),
            paired: None,
        },
    )
    .await
    .unwrap()
}

/// With no schedule both dates turn at midnight in the reader's zone, and
/// not before.
#[tokio::test]
async fn the_day_turns_at_the_readers_midnight() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(Set(AtomicU64::new(0)));
    clock.to("2026-03-04T12:00:00Z");
    let core = vault(dir.path(), clock.clone()).await;
    core.on_time_zone_changed("Asia/Tokyo").unwrap();
    let noon = day_mark(&core).await.unwrap();
    assert_eq!(noon.civil, jiff::civil::date(2026, 3, 4));
    assert_eq!(noon.planner, noon.civil);
    assert_eq!(noon.changes_at_ms, ms("2026-03-04T15:00:00Z"));

    clock.to("2026-03-04T14:59:59Z");
    assert!(!noon.turned(&day_mark(&core).await.unwrap()));
    clock.to("2026-03-04T15:00:00Z");
    let next = day_mark(&core).await.unwrap();
    assert!(noon.turned(&next));
    assert_eq!(next.civil, jiff::civil::date(2026, 3, 5));
    core.close().await.unwrap();
}

/// Under a schedule the day turns twice: the calendar's date at midnight,
/// and Today at the next wake time, where the planner day ends.
#[tokio::test]
async fn a_scheduled_day_turns_at_midnight_and_again_at_the_next_wake() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(Set(AtomicU64::new(0)));
    clock.to("2026-03-04T12:00:00Z");
    let core = vault(dir.path(), clock.clone()).await;
    for day in ["TU", "WE", "TH"] {
        core.submit(Command::SetPreference {
            key: format!("day_schedule.weekday.{day}"),
            value: PrefValue::DayWindow {
                wake: jiff::civil::time(9, 0, 0, 0),
                sleep: jiff::civil::time(2, 0, 0, 0),
            },
            target: PrefTarget::Vault,
        })
        .await
        .unwrap();
    }
    let evening = day_mark(&core).await.unwrap();
    assert_eq!(evening.changes_at_ms, ms("2026-03-05T00:00:00Z"));

    clock.to("2026-03-05T00:30:00Z");
    let past_midnight = day_mark(&core).await.unwrap();
    assert!(evening.turned(&past_midnight));
    assert_eq!(past_midnight.planner, jiff::civil::date(2026, 3, 4));
    assert_eq!(past_midnight.civil, jiff::civil::date(2026, 3, 5));
    assert_eq!(past_midnight.changes_at_ms, ms("2026-03-05T09:00:00Z"));

    clock.to("2026-03-05T09:00:00Z");
    let morning = day_mark(&core).await.unwrap();
    assert!(past_midnight.turned(&morning));
    assert_eq!(morning.planner, morning.civil);
    core.close().await.unwrap();
}
