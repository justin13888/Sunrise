//! The grid exports: days, drags and layout cross the seam unchanged, and a
//! moved block keeps its kind.

use super::*;
use jiff::civil::date;
use jiff::Timestamp;
use sunrise_domain::{Block, SunriseTime, Unknowns};
use sunrise_id::EntityKind;

const TZ: &str = "America/Toronto";
const HOUR: i64 = 3_600_000;

fn row(n: u8, starts_at: SunriseTime, ends_at: SunriseTime) -> BlockGridRow {
    BlockGridRow {
        block: BlockItem::from(&Block {
            id: EntityRef::new(EntityKind::Block, [n; 16]),
            created_at: Timestamp::UNIX_EPOCH,
            updated_at: Timestamp::UNIX_EPOCH,
            stream_id: None,
            starts_at,
            ends_at,
            title: Some("Deep work".into()),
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
        }),
        title: Some("Deep work".into()),
        task_titles: Vec::new(),
        occurrence_key: None,
    }
}

fn floating(day: i8, hour: i8) -> SunriseTime {
    SunriseTime::floating(date(2026, 3, day).at(hour, 0, 0, 0))
}

/// 2026-03-08 in Toronto: an item, the line it is beside and where a drag to
/// that line lands are one time, across the seam too.
#[test]
fn the_spring_forward_day_is_drawn_and_dragged_by_the_clock() {
    // Noon on Sunday 2026-03-08 in Toronto.
    let day = calendar_days(
        1_772_985_600_000,
        CalendarGridSpan::Day,
        Weekday::Su,
        TZ.into(),
    )
    .unwrap()[0];
    assert_eq!(day.end_ms - day.start_ms, 23 * HOUR);
    assert_eq!(
        calendar_step(day.start_ms, CalendarGridSpan::Day, 1, TZ.into()).unwrap(),
        day.end_ms
    );
    let column = BlockBounds {
        start_ms: day.start_ms,
        end_ms: day.end_ms,
    };
    let nine = BlockBounds {
        start_ms: day.start_ms + 8 * HOUR,
        end_ms: day.start_ms + 9 * HOUR,
    };
    let clock = clock_bounds(nine, column, TZ.into()).unwrap();
    assert_eq!((clock.top_ms, clock.bottom_ms), (9 * HOUR, 10 * HOUR));
    assert_eq!(
        drawn_block_bounds(9 * HOUR, 10 * HOUR, 15, day.start_ms, TZ.into()).unwrap(),
        nine
    );
    assert_eq!(
        dropped_task_start(9 * HOUR, 15, day.start_ms, TZ.into()).unwrap(),
        nine.start_ms
    );
    let edge = |gesture, delta| {
        dragged_block_edge(gesture, nine, delta, 15, day.start_ms, TZ.into()).unwrap()
    };
    assert_eq!(edge(BlockDragGesture::Move, -8 * HOUR), day.start_ms + HOUR);
    assert_eq!(edge(BlockDragGesture::ResizeEnd, HOUR), nine.end_ms + HOUR);
    let changes = clock_changes(column, TZ.into()).unwrap();
    assert_eq!(changes.len(), 1);
    assert!(!changes[0].repeated);
    assert_eq!(changes[0].clock.top_ms, 2 * HOUR);
    assert!(matches!(
        clock_bounds(nine, column, "Not/AZone".into()),
        Err(BindingError::BadTime { .. })
    ));
}

#[test]
fn layout_and_a_moved_block_keep_to_the_readers_zone_and_the_blocks_kind() {
    let days = calendar_days(
        1_772_985_600_000,
        CalendarGridSpan::Day,
        Weekday::Su,
        TZ.into(),
    )
    .unwrap();
    let r = row(1, floating(8, 9), floating(8, 10));
    let placed = lay_out_blocks(vec![r.clone()], days[0], TZ.into()).unwrap();
    assert_eq!(placed.len(), 1);
    // 09:00 on the 23-hour day is eight real hours after midnight.
    assert_eq!(placed[0].start_ms - days[0].start_ms, 8 * HOUR);
    assert_eq!(placed[0].clock.top_ms, 9 * HOUR);

    let edit = moved_block_edit(
        r.block,
        placed[0].start_ms + HOUR,
        placed[0].end_ms + HOUR,
        TZ.into(),
    )
    .unwrap();
    assert!(matches!(
        edit.starts_at,
        Some(TimeValue::Floating { civil }) if civil == date(2026, 3, 8).at(10, 0, 0, 0)
    ));
    assert!(edit.set_title.is_none() && !edit.clear_title);
}

#[test]
fn a_drawn_block_is_zoned_in_the_readers_zone() {
    let draft = grid_block_draft(
        1_772_985_600_000,
        1_772_985_600_000 + HOUR,
        TimeKind::Zoned,
        sunrise_domain::inbox_stream_ref(),
        None,
        Vec::new(),
        TZ.into(),
    )
    .unwrap();
    assert!(matches!(
        draft.starts_at,
        TimeValue::Zoned { ref tz, civil } if tz == TZ && civil == date(2026, 3, 8).at(12, 0, 0, 0)
    ));
}

/// 2026-11-01 in New York: a block drawn or edited to end at 01:00 EST ends at
/// 02:00, and an edit of every event is not lengthened by it (#1544).
#[test]
fn an_end_in_a_repeated_hour_is_not_cut_short_across_the_seam() {
    let ny = "America/New_York";
    let ms = |s: &str| s.parse::<Timestamp>().unwrap().as_millisecond();
    let (from, to) = (ms("2026-11-01T05:30Z"), ms("2026-11-01T06:15Z"));
    let ends = |t: Option<TimeValue>| match t {
        Some(TimeValue::Zoned { civil, .. } | TimeValue::Floating { civil }) => civil,
        other => panic!("{other:?}"),
    };
    let on = |h, m| date(2026, 11, 1).at(h, m, 0, 0);
    let draft = |to| {
        grid_block_draft(
            from,
            to,
            TimeKind::Zoned,
            sunrise_domain::inbox_stream_ref(),
            None,
            Vec::new(),
            ny.into(),
        )
    };
    assert_eq!(ends(Some(draft(to).unwrap().ends_at)), on(2, 0));
    assert!(draft(from).is_err());

    let block = row(
        1,
        SunriseTime::floating(on(9, 0)),
        SunriseTime::floating(on(9, 45)),
    )
    .block;
    let mut form = crate::editing::block_editor_form(block.clone(), ny.into()).unwrap();
    (form.starts_at_ms, form.ends_at_ms) = (from, to);
    let edit = crate::editing::block_editor_edit(block.clone(), form.clone(), ny.into()).unwrap();
    assert_eq!(ends(edit.ends_at), on(2, 0));
    let told = crate::editing::series_edit_times(
        block.clone(),
        String::new(),
        form.clone(),
        false,
        ny.into(),
    )
    .unwrap()
    .expect("01:15 is on screen, and every event ends at 02:15");
    assert_eq!(ends(Some(told.starts_at)), on(1, 30));
    assert_eq!(ends(Some(told.ends_at)), on(2, 15));
    assert_eq!(told.timezone, None);
    let edit = crate::editing::series_editor_edit(block.clone(), block, form, ny.into()).unwrap();
    assert_eq!(ends(edit.ends_at), on(2, 15));
}

#[test]
fn a_task_with_no_time_dropped_on_the_grid_takes_a_zoned_one() {
    let value = moved_start_value(None, 1_772_985_600_000, TZ.into()).unwrap();
    assert!(matches!(
        value,
        TimeValue::Zoned { ref tz, civil } if tz == TZ && civil == date(2026, 3, 8).at(12, 0, 0, 0)
    ));
    assert!(moved_start_value(None, 0, "Not/AZone".into()).is_err());
}
