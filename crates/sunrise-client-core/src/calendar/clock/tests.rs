//! A column ruled by the clock: where things are drawn, what a drag lands on,
//! and the two days a year the clocks change.

use super::*;
use crate::calendar::{calendar_days, place_spans, CalendarSpan, GridSpan};
use crate::civil::reader_zone;
use jiff::civil::date;
use sunrise_domain::Weekday;

const HOUR: i64 = 3_600_000;
const MINUTE: i64 = 60_000;

/// A column of `zone`'s calendar, for writing times on it as a clock reads.
struct Column {
    day: GridRange,
    zone: TimeZone,
}

impl Column {
    fn new(zone: &str, on: Date) -> Self {
        let zone = reader_zone(zone).unwrap();
        let noon = zone.to_zoned(on.at(12, 0, 0, 0)).unwrap();
        let day = calendar_days(
            noon.timestamp().as_millisecond(),
            CalendarSpan::Day,
            &Weekday::Su,
            &zone,
        )
        .unwrap()[0];
        assert_eq!(day.date, on);
        Self {
            day: GridRange {
                start_ms: day.start_ms,
                end_ms: day.end_ms,
            },
            zone,
        }
    }

    /// An ordinary day.
    fn plain() -> Self {
        Self::new("America/Toronto", date(2026, 3, 4))
    }

    /// 2:00 to 3:00 is skipped.
    fn spring() -> Self {
        Self::new("America/Toronto", date(2026, 3, 8))
    }

    /// 1:00 to 2:00 happens twice.
    fn fall() -> Self {
        Self::new("America/Toronto", date(2026, 11, 1))
    }

    /// The moment `ms` of elapsed time after midnight.
    fn elapsed(&self, ms: i64) -> i64 {
        self.day.start_ms + ms
    }

    fn drawn(&self, start_ms: i64, end_ms: i64) -> (i64, i64) {
        let span = clock_span(GridRange { start_ms, end_ms }, self.day, &self.zone).unwrap();
        (span.top_ms, span.bottom_ms)
    }

    fn create(&self, from: i64, to: i64) -> GridRange {
        drawn_range(from, to, 15, self.day.start_ms, &self.zone).unwrap()
    }

    fn drag(&self, mode: DragMode, start_ms: i64, end_ms: i64, delta: i64) -> i64 {
        let item = GridRange { start_ms, end_ms };
        dragged_edge(mode, item, delta, 15, self.day.start_ms, &self.zone).unwrap()
    }

    fn drop(&self, clock: i64) -> i64 {
        dropped_start(clock, 15, self.day.start_ms, &self.zone).unwrap()
    }

    fn changes(&self) -> Vec<(ClockChangeKind, i64, i64)> {
        clock_changes(self.day, &self.zone)
            .unwrap()
            .into_iter()
            .map(|c| (c.kind, c.clock.top_ms, c.clock.bottom_ms))
            .collect()
    }
}

#[test]
fn on_an_ordinary_day_the_clock_is_the_time_since_midnight() {
    let day = Column::plain();
    let (nine, ten) = (day.elapsed(9 * HOUR), day.elapsed(10 * HOUR));
    assert_eq!(day.drawn(nine, ten), (9 * HOUR, 10 * HOUR));
    assert_eq!(day.changes(), []);
    assert_eq!(
        day.drawn(day.elapsed(-3 * HOUR), day.elapsed(26 * HOUR)),
        (0, 24 * HOUR),
        "an item over both midnights fills the column"
    );
    assert_eq!(day.drawn(nine, nine), (9 * HOUR, 9 * HOUR));
}

#[test]
fn snapping_rounds_to_the_nearest_step_of_the_clock() {
    assert_eq!(snap(9 * HOUR + 7 * MINUTE, 15), 9 * HOUR);
    assert_eq!(snap(9 * HOUR + 8 * MINUTE, 15), 9 * HOUR + 15 * MINUTE);
    assert_eq!(snap(9 * HOUR + 20 * MINUTE, 30), 9 * HOUR + 30 * MINUTE);
    assert_eq!(snap(9 * HOUR + 4 * MINUTE, 5), 9 * HOUR + 5 * MINUTE);
    assert_eq!(snap(-7 * MINUTE, 15), 0);
    assert_eq!(
        snap(9 * HOUR + 4 * MINUTE, 0),
        9 * HOUR + 4 * MINUTE,
        "a step under a minute is one"
    );
    // India is UTC+5:30: a step counted from the epoch would offer :15.
    let india = Column::new("Asia/Kolkata", date(2026, 3, 4));
    assert_eq!(india.drop(9 * HOUR + MINUTE), india.elapsed(9 * HOUR));
}

#[test]
fn a_drawn_range_is_ordered_snapped_and_at_least_one_step() {
    let day = Column::plain();
    let up = day.create(11 * HOUR + 2 * MINUTE, 9 * HOUR + 58 * MINUTE);
    assert_eq!(
        (up.start_ms, up.end_ms),
        (day.elapsed(10 * HOUR), day.elapsed(11 * HOUR))
    );
    let flick = day.create(9 * HOUR + MINUTE, 9 * HOUR + 3 * MINUTE);
    assert_eq!(
        (flick.start_ms, flick.end_ms),
        (day.elapsed(9 * HOUR), day.elapsed(9 * HOUR + 15 * MINUTE))
    );
}

#[test]
fn a_drag_lands_on_the_snapped_time_under_the_edge_it_holds() {
    let day = Column::plain();
    let (nine, ten) = (day.elapsed(9 * HOUR), day.elapsed(10 * HOUR));
    let moved = |delta| day.drag(DragMode::Move, nine, ten, delta);
    assert_eq!(moved(HOUR), ten);
    assert_eq!(moved(8 * MINUTE), nine + 15 * MINUTE);
    assert_eq!(moved(7 * MINUTE), nine);
    let resized = |delta| day.drag(DragMode::ResizeEnd, nine, ten, delta);
    assert_eq!(resized(30 * MINUTE), ten + 30 * MINUTE);
    // An item that began yesterday is held by its own start.
    let late = day.elapsed(-HOUR);
    assert_eq!(
        day.drag(DragMode::Move, late, nine, 2 * HOUR),
        day.elapsed(HOUR)
    );
}

/// The defect this replaces: nine hours after midnight is 10:00 that day.
#[test]
fn an_item_after_the_clocks_go_forward_is_beside_its_own_label() {
    let day = Column::spring();
    assert_eq!(day.day.end_ms - day.day.start_ms, 23 * HOUR);
    let nine = day.elapsed(8 * HOUR);
    assert_eq!(day.drawn(nine, nine + HOUR), (9 * HOUR, 10 * HOUR));
    assert_eq!(
        day.drawn(day.elapsed(-HOUR), day.day.end_ms + HOUR),
        (0, 24 * HOUR)
    );
    assert_eq!(
        day.changes(),
        [(ClockChangeKind::Skipped, 2 * HOUR, 3 * HOUR)]
    );
}

#[test]
fn nothing_but_an_item_across_it_is_drawn_in_the_skipped_hour() {
    let day = Column::spring();
    let change = day.elapsed(2 * HOUR);
    assert_eq!(
        day.drawn(change - HOUR, change),
        (HOUR, 2 * HOUR),
        "an hour ending at the change is an hour tall"
    );
    assert_eq!(day.drawn(change, change + HOUR), (3 * HOUR, 4 * HOUR));
    assert_eq!(
        day.drawn(change - HOUR / 2, change + HOUR / 2),
        (HOUR + HOUR / 2, 3 * HOUR + HOUR / 2)
    );
}

#[test]
fn drags_around_the_skipped_hour_land_on_the_line_under_them() {
    let day = Column::spring();
    let change = day.elapsed(2 * HOUR);
    let nine = day.elapsed(8 * HOUR);

    let made = day.create(9 * HOUR, 10 * HOUR);
    assert_eq!((made.start_ms, made.end_ms), (nine, nine + HOUR));
    assert_eq!(day.drop(9 * HOUR), nine);

    // Nine up to one, across the gap, and back down again.
    let one = day.drag(DragMode::Move, nine, nine + HOUR, -8 * HOUR);
    assert_eq!(one, day.elapsed(HOUR));
    assert_eq!(day.drag(DragMode::Move, one, one + HOUR, 8 * HOUR), nine);

    // The bottom of 1:00 to the change is drawn at 2:00: an hour and a half
    // down is 3:30.
    let resized = |delta| day.drag(DragMode::ResizeEnd, one, change, delta);
    assert_eq!(resized(90 * MINUTE), change + 30 * MINUTE);
    assert_eq!(resized(-30 * MINUTE), change - 30 * MINUTE);
    assert_eq!(resized(3 * MINUTE), change, "let go where it was");
}

#[test]
fn the_whole_skipped_hour_is_the_moment_the_clocks_change() {
    let day = Column::spring();
    let change = day.elapsed(2 * HOUR);
    for clock in [2 * HOUR, 2 * HOUR + 30 * MINUTE, 3 * HOUR] {
        assert_eq!(day.drop(clock), change);
    }
    let across = day.create(HOUR + HOUR / 2, 2 * HOUR + HOUR / 2);
    assert_eq!(
        (across.start_ms, across.end_ms),
        (change - HOUR / 2, change)
    );
    let inside = day.create(2 * HOUR, 3 * HOUR);
    assert_eq!(
        (inside.start_ms, inside.end_ms),
        (change, change + 15 * MINUTE),
        "no time is in it, so it draws one step"
    );
}

#[test]
fn an_item_after_the_clocks_go_back_is_beside_its_own_label() {
    let day = Column::fall();
    assert_eq!(day.day.end_ms - day.day.start_ms, 25 * HOUR);
    let nine = day.elapsed(10 * HOUR);
    assert_eq!(day.drawn(nine, nine + HOUR), (9 * HOUR, 10 * HOUR));
    assert_eq!(day.drawn(nine, day.day.end_ms), (9 * HOUR, 24 * HOUR));
    assert_eq!(day.changes(), [(ClockChangeKind::Repeated, HOUR, 2 * HOUR)]);
    let made = day.create(9 * HOUR, 10 * HOUR);
    assert_eq!((made.start_ms, made.end_ms), (nine, nine + HOUR));
    assert_eq!(
        day.drag(DragMode::Move, nine, nine + HOUR, HOUR),
        nine + HOUR
    );
}

#[test]
fn both_passes_of_the_repeated_hour_are_drawn_in_its_one_row() {
    let day = Column::fall();
    let (first, second) = (day.elapsed(HOUR), day.elapsed(2 * HOUR));
    let half = HOUR / 2;
    for pass in [first, second] {
        assert_eq!(day.drawn(pass, pass + half), (HOUR, HOUR + half));
        assert_eq!(day.drawn(pass, pass + HOUR), (HOUR, 2 * HOUR));
    }
    assert_eq!(day.drawn(first, second + HOUR), (HOUR, 2 * HOUR));
    // 1:30 to 1:15 the second time round: the clock got to 2:00 on the way,
    // and an end above the start would draw nothing.
    assert_eq!(
        day.drawn(first + half, second + 15 * MINUTE),
        (HOUR + half, 2 * HOUR)
    );
}

/// One row holds both passes, so what is drawn over what is not what is on at
/// the same time.
#[test]
fn items_in_different_passes_share_the_width() {
    let day = Column::fall();
    let span = |key, from| GridSpan {
        key,
        start_ms: day.elapsed(from),
        end_ms: day.elapsed(from + HOUR),
    };
    let placed = place_spans(
        [
            span("second", 2 * HOUR),
            span("first", HOUR),
            span("later", 3 * HOUR),
        ],
        day.day,
        &day.zone,
    );
    let lanes: Vec<_> = placed
        .iter()
        .map(|p| (p.key, p.lane, p.lane_count))
        .collect();
    assert_eq!(lanes, [("first", 0, 2), ("second", 1, 2), ("later", 0, 1)]);
    assert_eq!(placed[2].clock.top_ms, 2 * HOUR);
}

#[test]
fn a_place_in_the_repeated_hour_is_its_first_pass_unless_the_drag_says_otherwise() {
    let day = Column::fall();
    let (first, second) = (day.elapsed(HOUR), day.elapsed(2 * HOUR));
    let quarter = 15 * MINUTE;
    assert_eq!(day.drop(HOUR + quarter), first + quarter);
    let made = day.create(HOUR, HOUR + quarter);
    assert_eq!((made.start_ms, made.end_ms), (first, first + quarter));
    let whole = day.create(HOUR, 2 * HOUR);
    assert_eq!(
        (whole.start_ms, whole.end_ms),
        (first, second + HOUR),
        "1:00 to 2:00 is both passes, as the clock has it"
    );

    // A moved item stays on its side of the change.
    let moved = |start, delta| day.drag(DragMode::Move, start, start + quarter, delta);
    assert_eq!(moved(first, quarter), first + quarter);
    assert_eq!(moved(second, quarter), second + quarter);
    assert_eq!(moved(second + 2 * HOUR, -2 * HOUR), second);
    assert_eq!(moved(day.elapsed(0), HOUR), first);
    assert_eq!(moved(second, 3 * MINUTE), second, "let go where it was");

    // An end is the earliest such time after its start, so the bottom of the
    // block is drawn on the line it was dropped on.
    let ends = |start, end, delta| day.drag(DragMode::ResizeEnd, start, end, delta);
    assert_eq!(
        ends(first, second + 2 * HOUR, -75 * MINUTE),
        first + 45 * MINUTE
    );
    assert_eq!(
        ends(second + quarter, second + 2 * HOUR, -75 * MINUTE),
        second + 45 * MINUTE
    );
    // Drawn to 2:00 because the clock got there; barely dragged, it keeps
    // the end it has.
    let back = second + quarter;
    assert_eq!(ends(first + 2 * quarter, back, 3 * MINUTE), back);
}

/// A half-hour change, and one at midnight.
#[test]
fn other_zones_changes_are_drawn_where_their_clocks_make_them() {
    let lord_howe = |on| Column::new("Australia/Lord_Howe", on);
    let spring = lord_howe(date(2026, 10, 4));
    let half = HOUR / 2;
    assert_eq!(
        spring.changes(),
        [(ClockChangeKind::Skipped, 2 * HOUR, 2 * HOUR + half)]
    );
    assert_eq!(spring.drop(9 * HOUR), spring.elapsed(9 * HOUR - half));
    let fall = lord_howe(date(2026, 4, 5));
    assert_eq!(
        fall.changes(),
        [(ClockChangeKind::Repeated, HOUR + half, 2 * HOUR)]
    );
    assert_eq!(fall.drop(9 * HOUR), fall.elapsed(9 * HOUR + half));

    // Cairo's clocks change at midnight: the day begins at 1:00 in spring,
    // and in autumn has a second 23:00.
    let cairo = |on| Column::new("Africa/Cairo", on);
    let spring = cairo(date(2026, 4, 24));
    assert_eq!(spring.changes(), [(ClockChangeKind::Skipped, 0, HOUR)]);
    assert_eq!(
        spring.drawn(spring.elapsed(0), spring.elapsed(HOUR)),
        (HOUR, 2 * HOUR)
    );
    assert_eq!(spring.drop(half), spring.elapsed(0));
    let fall = cairo(date(2026, 10, 29));
    assert_eq!(
        fall.changes(),
        [(ClockChangeKind::Repeated, 23 * HOUR, 24 * HOUR)]
    );
    assert_eq!(
        fall.drawn(fall.elapsed(24 * HOUR), fall.day.end_ms),
        (23 * HOUR, 24 * HOUR)
    );
}

/// Whatever the day, a block made on a line is drawn back on that line, and
/// dragged to another is drawn on that one.
#[test]
fn every_line_of_every_day_gives_back_the_place_it_was_dropped_on() {
    for day in [Column::plain(), Column::spring(), Column::fall()] {
        let skipped = |clock: i64| {
            day.changes().iter().any(|(kind, top, bottom)| {
                *kind == ClockChangeKind::Skipped && (*top..*bottom).contains(&clock)
            })
        };
        let evening = day.create(20 * HOUR, 21 * HOUR);
        for clock in (0..19 * HOUR).step_by(usize::try_from(15 * MINUTE).unwrap()) {
            if skipped(clock) {
                continue;
            }
            let top = |start_ms: i64| day.drawn(start_ms, start_ms + MINUTE).0;
            assert_eq!(top(day.create(clock, clock + HOUR).start_ms), clock);
            assert_eq!(top(day.drop(clock)), clock);
            let moved = day.drag(
                DragMode::Move,
                evening.start_ms,
                evening.end_ms,
                clock - 20 * HOUR,
            );
            assert_eq!(top(moved), clock);
        }
        for clock in (1..=12).map(|n| n * HOUR) {
            let from = day.create(0, HOUR);
            let end = day.drag(
                DragMode::ResizeEnd,
                from.start_ms,
                from.end_ms,
                clock - HOUR,
            );
            let bottom = day.drawn(from.start_ms, end).1;
            // 3:00 on the spring day is the change, whose items end at 2:00.
            let expected = if skipped(clock - HOUR) {
                clock - HOUR
            } else {
                clock
            };
            assert_eq!(bottom, expected);
        }
    }
}
