//! The time preferences, the home clock, the turn of the day and the shared
//! lane layout across the seam (#1488), against a real vault.
//! `flavor = "multi_thread"` for the reason `seam.rs` gives.

use sunrise_core_bindings::calendar::{
    calendar_days, place_on_grid, BlockBounds, CalendarGridSpan, GridSpanItem,
};
use sunrise_core_bindings::dto::{PreferenceTarget, PreferenceValue, TimeValue};
use sunrise_core_bindings::time_settings::{
    day_turned, default_time_settings, follow_calendar_anchor, home_hours, shows_home_time,
};
use sunrise_core_bindings::{BindingError, CoreCommand};
use sunrise_domain::Weekday;

mod support;
use support::{draft, open_core};

const HOUR: i64 = 3_600_000;
/// Wednesday 2026-03-04, 12:00 in Tokyo.
const NOON_IN_TOKYO: i64 = 1_772_593_200_000;

fn text(key: &str, value: &str) -> CoreCommand {
    CoreCommand::SetPreference {
        key: key.into(),
        value: PreferenceValue::Text {
            value: value.into(),
        },
        target: PreferenceTarget::Vault,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_vault_answers_its_time_settings_together() {
    let (_dir, core) = open_core().await;
    let untouched = core.time_settings().await.unwrap();
    assert_eq!(untouched, default_time_settings());
    core.submit(CoreCommand::SetPreference {
        key: "week_start".into(),
        value: PreferenceValue::Weekday { day: Weekday::Mo },
        target: PreferenceTarget::Vault,
    })
    .await
    .unwrap();
    core.submit(text("home_timezone", "Asia/Tokyo"))
        .await
        .unwrap();
    let set = core.time_settings().await.unwrap();
    assert_eq!(set.week_start, Weekday::Mo);
    assert_eq!(set.home_zone.as_deref(), Some("Asia/Tokyo"));
    core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_day_that_has_not_ended_has_not_turned() {
    let (_dir, core) = open_core().await;
    let before = i64::try_from(core.now_ms()).unwrap();
    let mark = core.day_mark().await.unwrap();
    assert!(mark.changes_at_ms > before);
    assert!(!day_turned(mark, mark));
    core.shutdown().await;
}

/// A language chosen after the upkeep has started takes effect with no
/// further call: "runs" stems to "running" in English only.
#[tokio::test(flavor = "multi_thread")]
async fn the_search_upkeep_follows_the_content_language() {
    use sunrise_core_bindings::{CoreQuery, CoreQueryResult};
    let (_dir, core) = open_core().await;
    core.submit(CoreCommand::CreateTask {
        draft: draft("running shoes"),
    })
    .await
    .unwrap();
    core.start_search_upkeep().unwrap();
    core.submit(text("search.content_language", "ko"))
        .await
        .unwrap();
    for _ in 0..1000 {
        let found = core
            .query(CoreQuery::SearchGrouped {
                text: "runs".into(),
                now_ms: core.now_ms(),
                prefix: false,
                per_group: None,
            })
            .await
            .unwrap();
        if matches!(found, CoreQueryResult::Search { results } if results.groups.is_empty()) {
            core.shutdown().await;
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("the index never followed the language");
}

#[test]
fn the_grid_places_blocks_and_tasks_in_one_set_of_lanes() {
    let day = calendar_days(
        NOON_IN_TOKYO,
        CalendarGridSpan::Day,
        Weekday::Su,
        "Asia/Tokyo".into(),
    )
    .unwrap()[0];
    let span = |key: &str, from: i64, to: i64| GridSpanItem {
        key: key.into(),
        start_ms: day.start_ms + from * HOUR,
        end_ms: day.start_ms + to * HOUR,
    };
    let placed = place_on_grid(
        vec![
            span("task", 17, 18),
            span("block", 9, 11),
            span("other", 10, 12),
        ],
        BlockBounds {
            start_ms: day.start_ms,
            end_ms: day.end_ms,
        },
        "Asia/Tokyo".into(),
    )
    .unwrap();
    let lanes: Vec<_> = placed
        .iter()
        .map(|p| (p.key.as_str(), p.lane, p.lane_count))
        .collect();
    assert_eq!(lanes, [("block", 0, 2), ("other", 1, 2), ("task", 0, 1)]);
}

#[test]
fn the_home_clock_is_read_beside_the_readers_and_a_bad_zone_is_refused() {
    let tz = || "Asia/Tokyo".to_owned();
    let days = calendar_days(NOON_IN_TOKYO, CalendarGridSpan::Day, Weekday::Su, tz()).unwrap();
    let hours = home_hours(days.clone(), "Asia/Kolkata".into(), tz()).unwrap();
    assert_eq!(hours[12].at_ms, [NOON_IN_TOKYO]);
    assert!(home_hours(days.clone(), tz(), tz()).unwrap().is_empty());
    assert!(matches!(
        home_hours(days, "Not/AZone".into(), tz()),
        Err(BindingError::BadTime { .. })
    ));
    let zoned = TimeValue::Zoned {
        civil: jiff::civil::date(2026, 3, 4).at(12, 0, 0, 0),
        tz: tz(),
    };
    assert!(shows_home_time(zoned, "Asia/Kolkata".into(), tz()).unwrap());
    let next_day = NOON_IN_TOKYO + 24 * HOUR;
    assert_eq!(
        follow_calendar_anchor(NOON_IN_TOKYO, NOON_IN_TOKYO, tz(), next_day, tz()).unwrap(),
        next_day
    );
}
