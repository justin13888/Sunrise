//! The shared time settings, the home clock, and an anchor that follows the
//! day and the zone.

use super::*;
use crate::calendar::{calendar_days, CalendarSpan};
use jiff::civil::date;
use jiff::Timestamp;
use sunrise_domain::{PrefScope, PrefSource};

fn zone(name: &str) -> TimeZone {
    TimeZone::get(name).unwrap()
}

fn ms(at: &str) -> i64 {
    at.parse::<Timestamp>().unwrap().as_millisecond()
}

fn set(key: &'static str, value: PrefValue) -> ResolvedPref {
    ResolvedPref {
        key,
        scope: PrefScope::Vault,
        value: Some(value),
        source: PrefSource::Vault,
        vault_set: true,
    }
}

#[test]
fn an_untouched_vault_reads_as_the_key_tables_defaults() {
    assert_eq!(
        time_settings(&[]),
        TimeSettings {
            week_start: Weekday::Su,
            home_zone: None,
            default_task_duration_s: 1800,
            stale_after_days: 14,
            content_language: None,
        }
    );
}

#[test]
fn every_setting_is_read_from_its_own_key() {
    let prefs = [
        set("week_start", PrefValue::Weekday(Weekday::Mo)),
        set("home_timezone", PrefValue::Text("Asia/Tokyo".into())),
        set("planner.default_task_duration_s", PrefValue::Uint(2700)),
        set("stale_after_days", PrefValue::Uint(0)),
        set("search.content_language", PrefValue::Text("ko".into())),
    ];
    assert_eq!(
        time_settings(&prefs),
        TimeSettings {
            week_start: Weekday::Mo,
            home_zone: Some("Asia/Tokyo".into()),
            default_task_duration_s: 2700,
            stale_after_days: 0,
            content_language: Some("ko".into()),
        }
    );
}

/// Only a commitment in a place has a time at home worth reading.
#[test]
fn only_a_zoned_value_shows_its_time_at_home_and_only_away_from_it() {
    let (tokyo, toronto) = (zone("Asia/Tokyo"), zone("America/Toronto"));
    let nine = date(2026, 3, 4).at(9, 0, 0, 0);
    let zoned = SunriseTime::zoned(nine, "Asia/Tokyo");
    assert!(shows_home_time(&zoned, &toronto, &tokyo));
    assert!(!shows_home_time(&zoned, &tokyo, &tokyo), "at home");
    // Another name for the same clock is still home.
    assert!(!shows_home_time(&zoned, &zone("Asia/Seoul"), &tokyo));
    for elsewhere in [
        SunriseTime::floating(nine),
        SunriseTime::all_day(nine.date()),
        SunriseTime::instant("2026-03-04T00:00:00Z".parse().unwrap()),
    ] {
        assert!(
            !shows_home_time(&elsewhere, &toronto, &tokyo),
            "{elsewhere:?}"
        );
    }
}

/// London and Lagos agree in winter and differ in summer, so whether there
/// is a second time to show is asked of the instant, not of the zones.
#[test]
fn two_zones_differ_only_at_the_instants_their_clocks_do() {
    let (london, lagos) = (zone("Europe/London"), zone("Africa/Lagos"));
    let at = |month| SunriseTime::zoned(date(2026, month, 1).at(9, 0, 0, 0), "Europe/London");
    // Lagos is UTC+1 all year; London joins it from late March.
    assert!(shows_home_time(&at(1), &lagos, &london));
    assert!(!shows_home_time(&at(7), &lagos, &london));
}

fn days(anchor: &str, span: CalendarSpan, reader: &TimeZone) -> Vec<CalendarDay> {
    calendar_days(ms(anchor), span, &Weekday::Su, reader).unwrap()
}

#[test]
fn the_home_hours_read_the_home_clock_on_each_hour_line() {
    let (tokyo, kolkata) = (zone("Asia/Tokyo"), zone("Asia/Kolkata"));
    let day = days("2026-03-04T03:00:00Z", CalendarSpan::Day, &tokyo);
    let hours = home_hours(&day, &kolkata, &tokyo);
    assert_eq!(hours.len(), 24);
    // 09:00 in Tokyo is 05:30 in Kolkata, a half hour the label must keep.
    assert_eq!(hours[9].at_ms, [ms("2026-03-04T00:00:00Z")]);
    assert!(home_hours(&day, &zone("Asia/Seoul"), &tokyo).is_empty());
}

/// The clocks change in Toronto on 2026-03-08 and never in Tokyo, so that
/// Tokyo week has two readings on every line, and the week after has one.
#[test]
fn a_week_the_offset_changes_in_has_two_readings_a_line() {
    let (tokyo, toronto) = (zone("Asia/Tokyo"), zone("America/Toronto"));
    let week = days("2026-03-10T03:00:00Z", CalendarSpan::Week, &tokyo);
    let hours = home_hours(&week, &toronto, &tokyo);
    let read = |line: &HomeHour| {
        line.at_ms
            .iter()
            .map(|at| {
                instant(*at)
                    .unwrap()
                    .to_zoned(toronto.clone())
                    .time()
                    .hour()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(read(&hours[9]), [19, 20]);
    let after = days("2026-03-17T03:00:00Z", CalendarSpan::Week, &tokyo);
    let hours = home_hours(&after, &toronto, &tokyo);
    assert_eq!(read(&hours[9]), [20]);
}

/// The reader's own spring-forward skips 02:00, which has no instant that
/// day; reading it anyway would label the line with 03:00's.
#[test]
fn an_hour_the_readers_clock_skips_has_no_reading() {
    let (toronto, tokyo) = (zone("America/Toronto"), zone("Asia/Tokyo"));
    let day = days("2026-03-08T16:00:00Z", CalendarSpan::Day, &toronto);
    let hours = home_hours(&day, &tokyo, &toronto);
    assert!(hours[2].at_ms.is_empty());
    assert_eq!(hours[3].at_ms, [ms("2026-03-08T07:00:00Z")]);
}

#[test]
fn a_grid_on_today_follows_the_day_and_one_turned_elsewhere_does_not() {
    let tz = zone("America/Toronto");
    let monday_night = ms("2026-03-03T03:00:00Z");
    let tuesday = ms("2026-03-03T13:00:00Z");
    let opened = ms("2026-03-02T14:00:00Z");
    assert_eq!(
        follow_anchor(opened, monday_night, &tz, tuesday, &tz),
        tuesday
    );
    let last_week = ms("2026-02-24T14:00:00Z");
    assert_eq!(
        follow_anchor(last_week, monday_night, &tz, tuesday, &tz),
        last_week
    );
}

/// Midnight on the 24th in Toronto is still the 23rd in Los Angeles. A grid
/// the user turned to the 24th keeps showing the 24th after they land.
#[test]
fn a_grid_turned_elsewhere_keeps_its_date_across_a_zone_change() {
    let (toronto, los_angeles) = (zone("America/Toronto"), zone("America/Los_Angeles"));
    let the_24th = ms("2026-02-24T05:00:00Z");
    let now = ms("2026-03-03T13:00:00Z");
    let moved = follow_anchor(the_24th, now, &toronto, now, &los_angeles);
    assert_eq!(
        instant(moved).unwrap().to_zoned(los_angeles).datetime(),
        date(2026, 2, 24).at(0, 0, 0, 0)
    );
    assert_eq!(
        follow_anchor(i64::MAX, now, &toronto, now, &TimeZone::UTC),
        i64::MAX
    );
}
