//! The grid's days, layout and new blocks, ported from the Apple app's
//! `BlockLayoutTests` and `CalendarModelTests`. Snapping, drags and the days
//! the clocks change are in `clock/tests.rs`.

use super::*;
use crate::civil::reader_zone;
use jiff::civil::date;
use jiff::Timestamp;
use sunrise_domain::{SunriseTime, Unknowns};
use sunrise_id::EntityKind;

const HOUR: i64 = 3_600_000;
const MINUTE: i64 = 60_000;
/// 2026-03-04T00:00:00Z.
const DAY_START: i64 = 1_772_582_400_000;

fn utc() -> TimeZone {
    reader_zone("UTC").unwrap()
}

fn toronto() -> TimeZone {
    reader_zone("America/Toronto").unwrap()
}

fn utc_day() -> CalendarDay {
    CalendarDay {
        date: date(2026, 3, 4),
        start_ms: DAY_START,
        end_ms: DAY_START + 24 * HOUR,
    }
}

/// The same day as the stretch a column covers.
fn utc_window() -> GridRange {
    GridRange {
        start_ms: DAY_START,
        end_ms: DAY_START + 24 * HOUR,
    }
}

fn at(hour: i64, minute: i64) -> i64 {
    DAY_START + hour * HOUR + minute * MINUTE
}

fn id(n: u8) -> EntityRef {
    EntityRef::new(EntityKind::Block, [n; 16])
}

fn block_between(n: u8, starts_at: SunriseTime, ends_at: SunriseTime) -> Block {
    Block {
        id: id(n),
        created_at: Timestamp::UNIX_EPOCH,
        updated_at: Timestamp::UNIX_EPOCH,
        stream_id: None,
        starts_at,
        ends_at,
        title: Some(format!("block {n}")),
        title_track_task: false,
        tasks: std::collections::BTreeSet::new(),
        occurrence_tasks: std::collections::BTreeSet::new(),
        deleted: false,
        kind: None,
        rrule: None,
        exceptions: std::collections::BTreeMap::new(),
        split_from: None,
        location: None,
        notes: None,
        source: None,
        external_id: None,
        unknown: Unknowns::new(),
    }
}

fn block(n: u8, from_ms: i64, to_ms: i64) -> Block {
    let t = |ms| SunriseTime::instant(Timestamp::from_millisecond(ms).unwrap());
    block_between(n, t(from_ms), t(to_ms))
}

fn place(blocks: &[Block]) -> Vec<PlacedBlock> {
    place_blocks(blocks, &utc_day(), &utc())
}

#[test]
fn a_block_inside_the_day_keeps_its_own_times() {
    let placed = place(&[block(1, at(9, 0), at(10, 0))]);
    assert_eq!(placed.len(), 1);
    assert_eq!(
        (placed[0].start_ms, placed[0].end_ms),
        (at(9, 0), at(10, 0))
    );
    assert_eq!(placed[0].lane_count, 1);
}

/// `Query::DayBlocks` returns anything overlapping the day, so a block that
/// runs in from yesterday or out past midnight is clamped to the column.
#[test]
fn a_block_crossing_midnight_is_clamped_and_one_ending_at_it_is_not_on_the_day() {
    let placed = place(&[
        block(1, at(-3, 0), at(2, 0)),
        block(2, at(22, 0), at(26, 0)),
    ]);
    assert_eq!(
        (placed[0].start_ms, placed[0].end_ms),
        (DAY_START, at(2, 0))
    );
    assert_eq!(placed[1].end_ms, DAY_START + 24 * HOUR);
    assert!(place(&[block(1, at(-2, 0), DAY_START)]).is_empty());
}

#[test]
fn overlapping_blocks_share_the_width_and_back_to_back_ones_do_not() {
    let placed = place(&[
        block(1, at(9, 0), at(11, 0)),
        block(2, at(10, 0), at(12, 0)),
    ]);
    assert!(placed.iter().all(|p| p.lane_count == 2));
    assert_ne!(placed[0].lane, placed[1].lane);

    let placed = place(&[
        block(1, at(9, 0), at(10, 0)),
        block(2, at(10, 0), at(11, 0)),
    ]);
    assert!(placed.iter().all(|p| p.lane_count == 1));
}

/// A overlaps B and B overlaps C, but A and C do not touch: all three share
/// the width, and C reuses A's column.
#[test]
fn transitively_overlapping_blocks_all_share_the_width() {
    let placed = place(&[
        block(1, at(9, 0), at(11, 0)),
        block(2, at(10, 0), at(13, 0)),
        block(3, at(12, 0), at(14, 0)),
    ]);
    assert!(placed.iter().all(|p| p.lane_count == 2));
    let lane = |n| placed.iter().find(|p| p.id == id(n)).unwrap().lane;
    assert_ne!(lane(1), lane(2));
    assert_eq!(lane(3), lane(1));
}

/// Blocks and planned tasks are one kind of thing to the packer, so a task
/// has the column to itself unless something is on at the same time (#1449).
#[test]
fn a_block_and_a_task_share_the_width_only_where_they_overlap() {
    let span = |key: &'static str, start_ms: i64, end_ms: i64| GridSpan {
        key,
        start_ms,
        end_ms,
    };
    let placed = place_spans(
        [
            span("task:dentist", at(17, 30), at(18, 30)),
            span("block:focus", at(9, 0), at(11, 0)),
            span("task:call", at(10, 0), at(10, 30)),
            span("task:late", at(23, 45), at(24, 15)),
        ],
        utc_window(),
        &utc(),
    );
    let lanes: Vec<_> = placed
        .iter()
        .map(|p| (p.key, p.lane, p.lane_count))
        .collect();
    assert_eq!(
        lanes,
        [
            ("block:focus", 0, 2),
            ("task:call", 1, 2),
            ("task:dentist", 0, 1),
            ("task:late", 0, 1),
        ]
    );
    assert_eq!(placed[3].end_ms, utc_window().end_ms, "clamped at midnight");
}

/// Two that start together keep their lanes however the query ordered them.
#[test]
fn spans_that_start_together_are_ordered_by_key() {
    let span = |key: u8| GridSpan {
        key,
        start_ms: at(9, 0),
        end_ms: at(10, 0),
    };
    let there = place_spans([span(2), span(1)], utc_window(), &utc());
    assert_eq!(there, place_spans([span(1), span(2)], utc_window(), &utc()));
    assert_eq!((there[0].key, there[0].lane), (1, 0));
}

#[test]
fn placement_is_by_start_then_id_and_skips_what_cannot_be_placed() {
    let unknown = SunriseTime::Unknown {
        kind: "lunar".into(),
        raw: Unknowns::default(),
    };
    let lost = block_between(9, unknown.clone(), unknown);
    let placed = place(&[
        block(2, at(9, 0), at(10, 0)),
        lost,
        block(1, at(9, 0), at(10, 0)),
    ]);
    assert_eq!(
        placed.iter().map(|p| p.id).collect::<Vec<_>>(),
        [id(1), id(2)]
    );
}

/// A floating block is drawn where the reader is: 09:00 floating sits at
/// 09:00 on a Toronto column.
#[test]
fn a_floating_block_is_placed_in_the_readers_zone() {
    let tz = toronto();
    let days = calendar_days(DAY_START + 17 * HOUR, CalendarSpan::Day, &Weekday::Su, &tz).unwrap();
    let nine = block_between(
        1,
        SunriseTime::floating(date(2026, 3, 4).at(9, 0, 0, 0)),
        SunriseTime::floating(date(2026, 3, 4).at(10, 0, 0, 0)),
    );
    let placed = place_blocks(&[nine], &days[0], &tz);
    assert_eq!(placed[0].start_ms - days[0].start_ms, 9 * HOUR);
}

#[test]
fn a_week_starts_on_the_preference_and_steps_by_civil_days() {
    let tz = toronto();
    // Wednesday 2026-03-04, 12:00 in Toronto.
    let wed_noon = DAY_START + 17 * HOUR;
    let sunday_first = calendar_days(wed_noon, CalendarSpan::Week, &Weekday::Su, &tz).unwrap();
    assert_eq!(sunday_first.len(), 7);
    assert_eq!(sunday_first[0].date, date(2026, 3, 1));
    assert_eq!(sunday_first[6].date, date(2026, 3, 7));
    let monday_first = calendar_days(wed_noon, CalendarSpan::Week, &Weekday::Mo, &tz).unwrap();
    assert_eq!(monday_first[0].date, date(2026, 3, 2));
    // The week holding spring-forward is an hour short of 168.
    let span = monday_first[6].end_ms - monday_first[0].start_ms;
    assert_eq!(span, 7 * 24 * HOUR - HOUR);

    let next = step_anchor(wed_noon, CalendarSpan::Week, 1, &tz).unwrap();
    assert_eq!(
        next - wed_noon,
        7 * 24 * HOUR - HOUR,
        "noon a week on, not 168 hours"
    );
    let back = step_anchor(next, CalendarSpan::Day, -1, &tz).unwrap();
    let back_day = Timestamp::from_millisecond(back)
        .unwrap()
        .to_zoned(tz)
        .datetime();
    assert_eq!(back_day, date(2026, 3, 10).at(12, 0, 0, 0));
}

#[test]
fn a_new_block_takes_the_kind_asked_for_at_both_ends() {
    let tz = toronto();
    let draft = new_block_draft(
        DAY_START + 14 * HOUR,
        DAY_START + 15 * HOUR,
        NEW_BLOCK_KIND,
        None,
        Some("  ".into()),
        vec![],
        &tz,
    )
    .unwrap();
    assert_eq!(
        draft.starts_at,
        SunriseTime::zoned(date(2026, 3, 4).at(9, 0, 0, 0), "America/Toronto")
    );
    assert_eq!(
        draft.ends_at,
        SunriseTime::zoned(date(2026, 3, 4).at(10, 0, 0, 0), "America/Toronto")
    );
    assert_eq!(draft.title, None, "a blank title lets the core shadow-copy");
}

/// Dragging a block keeps its kind; the Apple model's `sameKind` rule, now
/// sending only the bound that moved.
#[test]
fn a_dragged_block_keeps_its_kind_and_sends_only_what_moved() {
    let tz = toronto();
    let floating = block_between(
        1,
        SunriseTime::floating(date(2026, 3, 4).at(9, 0, 0, 0)),
        SunriseTime::floating(date(2026, 3, 4).at(10, 0, 0, 0)),
    );
    let nine = DAY_START + 14 * HOUR;
    let patch = moved_block_patch(&floating, nine, Some(nine + 2 * HOUR), &tz).unwrap();
    assert!(patch.starts_at.is_none());
    assert_eq!(
        patch.ends_at,
        Some(SunriseTime::floating(date(2026, 3, 4).at(11, 0, 0, 0)))
    );
    assert!(patch.title.is_none() && patch.title_track_task.is_none());

    let moved = moved_block_patch(&floating, nine + HOUR, Some(nine + 2 * HOUR), &tz).unwrap();
    assert_eq!(
        moved.starts_at,
        Some(SunriseTime::floating(date(2026, 3, 4).at(10, 0, 0, 0)))
    );
    assert!(moved_block_patch(&floating, nine, Some(nine), &tz).is_err());
}

#[test]
fn a_merge_is_one_command() {
    let a = block(1, at(9, 0), at(11, 0));
    let b = block(2, at(10, 0), at(13, 0));
    assert!(matches!(
        merge_command(&a, &b, &utc()).unwrap(),
        Command::MergeBlocks { a: x, b: y } if x == a.id && y == b.id
    ));
}

/// Two untitled blocks over two tasks each have no single title to shadow:
/// the union is refused before anything is written.
#[test]
fn a_merge_that_would_not_validate_writes_nothing() {
    let mut a = block(1, at(9, 0), at(11, 0));
    let mut b = block(2, at(10, 0), at(13, 0));
    a.title = None;
    b.title = None;
    a.tasks.insert(EntityRef::new(EntityKind::Task, [5; 16]));
    b.tasks.insert(EntityRef::new(EntityKind::Task, [6; 16]));
    assert!(matches!(
        merge_command(&a, &b, &utc()),
        Err(MergeError::Invalid(_))
    ));
}

/// A block drawn to end in the second pass of a repeated hour is stored to the
/// end of that hour, in either wall-clock kind, and an instant as it is
/// (#1544).
#[test]
fn a_new_block_is_never_shorter_than_was_drawn() {
    for (zone, from, to, start, end) in [
        // 00:45 EDT to 01:00 EST, and 01:30 EDT to 01:15 EST.
        (
            "America/New_York",
            "2026-11-01T04:45Z",
            "2026-11-01T06:00Z",
            "2026-11-01T00:45",
            "2026-11-01T02:00",
        ),
        (
            "America/New_York",
            "2026-11-01T05:30Z",
            "2026-11-01T06:15Z",
            "2026-11-01T01:30",
            "2026-11-01T02:00",
        ),
        // 01:45 +11 to 01:45 +10:30.
        (
            "Australia/Lord_Howe",
            "2026-04-04T14:45Z",
            "2026-04-04T15:15Z",
            "2026-04-05T01:45",
            "2026-04-05T02:00",
        ),
    ] {
        let tz = reader_zone(zone).unwrap();
        let ms = |s: &str| s.parse::<Timestamp>().unwrap().as_millisecond();
        let civil = |s: &str| s.parse::<jiff::civil::DateTime>().unwrap();
        let draft =
            |kind| new_block_draft(ms(from), ms(to), kind, None, None, vec![], &tz).unwrap();
        let zoned = draft(TimeKind::Zoned);
        assert_eq!(zoned.starts_at, SunriseTime::zoned(civil(start), zone));
        assert_eq!(
            zoned.ends_at,
            SunriseTime::zoned(civil(end), zone),
            "{from} {to}"
        );
        let floating = draft(TimeKind::Floating);
        assert_eq!(floating.starts_at, SunriseTime::floating(civil(start)));
        assert_eq!(
            floating.ends_at,
            SunriseTime::floating(civil(end)),
            "{from} {to}"
        );
        assert_eq!(
            draft(TimeKind::Instant).ends_at,
            SunriseTime::instant(to.parse().unwrap())
        );
        assert_eq!(
            new_block_draft(ms(to), ms(from), TimeKind::Zoned, None, None, vec![], &tz)
                .unwrap_err(),
            EditorError::EndNotAfterStart
        );
    }
}

/// What moves on the grid keeps its kind and its zone, and anything with no
/// time of day to keep is given the grid's.
#[test]
fn a_moved_start_keeps_its_kind_or_takes_the_grids() {
    let tz = toronto();
    let ms = at(15, 0);
    let nine = |zone: &str| SunriseTime::zoned(date(2026, 3, 3).at(9, 0, 0, 0), zone);
    let ten = date(2026, 3, 4).at(10, 0, 0, 0);
    let grid = SunriseTime::zoned(ten, "America/Toronto");
    let unknown = SunriseTime::Unknown {
        kind: "lunar".into(),
        raw: Unknowns::default(),
    };
    for (stored, want) in [
        (
            Some(nine("Europe/Berlin")),
            SunriseTime::zoned(date(2026, 3, 4).at(16, 0, 0, 0), "Europe/Berlin"),
        ),
        (
            Some(SunriseTime::floating(date(2026, 3, 3).at(9, 0, 0, 0))),
            SunriseTime::floating(ten),
        ),
        (
            Some(SunriseTime::instant(Timestamp::UNIX_EPOCH)),
            SunriseTime::instant(Timestamp::from_millisecond(ms).unwrap()),
        ),
        (Some(SunriseTime::all_day(date(2026, 3, 3))), grid.clone()),
        (Some(unknown), grid.clone()),
        (None, grid),
    ] {
        assert_eq!(moved_start(stored.as_ref(), ms, &tz).unwrap(), want);
    }
}

/// A block moved with no end named keeps how long it lasts, and a repeating
/// one the length its clock times say: 01:00 to 02:00 lasts two hours as the
/// clocks go back, and the series does not.
#[test]
fn a_block_moved_without_an_end_lengthens_no_series() {
    let tz = reader_zone("America/New_York").unwrap();
    let on = |h| SunriseTime::floating(date(2026, 11, 1).at(h, 0, 0, 0));
    let nine = on(9).to_instant(&tz).unwrap().as_millisecond();
    let mut b = block_between(1, on(1), on(2));
    let patch = moved_block_patch(&b, nine, None, &tz).unwrap();
    assert_eq!(patch.ends_at, Some(on(11)));

    b.rrule = Some(sunrise_domain::RRule::parse("FREQ=WEEKLY").unwrap());
    let patch = moved_block_patch(&b, nine, None, &tz).unwrap();
    assert_eq!(
        (patch.starts_at, patch.ends_at),
        (Some(on(9)), Some(on(10)))
    );

    // 45 minutes to 01:15 EST, of a series: not the 30 to 02:00.
    let quarter = |h, m| SunriseTime::floating(date(2026, 11, 1).at(h, m, 0, 0));
    b.starts_at = on(9);
    b.ends_at = quarter(9, 45);
    let half_past = quarter(1, 30).to_instant(&tz).unwrap().as_millisecond();
    let patch = moved_block_patch(&b, half_past, Some(half_past + 45 * MINUTE), &tz).unwrap();
    assert_eq!(patch.ends_at, Some(quarter(2, 15)));
}

/// A block that holds a rule for routines repeats on no day, so it is moved as
/// the single block it shows as, keeping the time it lasts (#1584).
#[test]
fn a_block_with_a_rule_for_routines_is_moved_as_a_single_one() {
    let tz = reader_zone("America/New_York").unwrap();
    let on = |h| SunriseTime::floating(date(2026, 11, 1).at(h, 0, 0, 0));
    let nine = on(9).to_instant(&tz).unwrap().as_millisecond();
    let mut b = block_between(1, on(1), on(2));
    b.rrule = Some(sunrise_domain::RRule::parse("FREQ=AFTER_COMPLETION;UNIT=day").unwrap());
    let patch = moved_block_patch(&b, nine, None, &tz).unwrap();
    assert_eq!(patch.ends_at, Some(on(11)));
}

/// A repeating block moved with no end named keeps its length as clock times,
/// also where the kept end is in the hour the night skips: 09:00 to 10:00
/// moved to 01:30 ends at 02:30, which that night shows as 03:30, and no event
/// becomes two hours long (#1544).
#[test]
fn a_kept_end_in_a_skipped_hour_lengthens_no_series() {
    for (zone, day, until, to, want) in [
        (
            "America/New_York",
            date(2026, 3, 8),
            (10, 0),
            (1, 30),
            (2, 30),
        ),
        (
            "Australia/Lord_Howe",
            date(2026, 10, 4),
            (9, 30),
            (1, 45),
            (2, 15),
        ),
    ] {
        let tz = reader_zone(zone).unwrap();
        let on = |(h, m)| SunriseTime::zoned(day.at(h, m, 0, 0), zone);
        let mut b = block_between(1, on((9, 0)), on(until));
        b.rrule = Some(sunrise_domain::RRule::parse("FREQ=WEEKLY").unwrap());
        let start = on(to).to_instant(&tz).unwrap().as_millisecond();
        let patch = moved_block_patch(&b, start, None, &tz).unwrap();
        assert_eq!(
            (patch.starts_at, patch.ends_at),
            (Some(on(to)), Some(on(want))),
            "{zone}"
        );
    }
}
