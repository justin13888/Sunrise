//! What a shift keeps primary and what it sets aside (ADR-0073 §5).

use super::*;

/// A shift with focus keeps its streams and the tasks carrying its contexts
/// primary and demotes the rest; one with none demotes nothing.
#[test]
fn a_shift_keeps_its_streams_and_contexts_primary() {
    let trip_stream = eref(EntityKind::Stream, 1);
    let work_stream = eref(EntityKind::Stream, 2);
    let travel_ctx = eref(EntityKind::Context, 3);
    let mut s = shift("Travel: Tokyo", utc(2026, 6, 10, 0, 0), None, None);
    let task = |stream: Option<EntityRef>, ctx: Option<EntityRef>| {
        Task::from_draft(
            eref(EntityKind::Task, 9),
            utc(2026, 6, 1, 0, 0),
            TaskDraft {
                stream_id: stream,
                contexts: ctx.into_iter().collect(),
                ..TaskDraft::default()
            },
        )
    };
    assert!(!s.has_focus());
    assert!(s.keeps_stream_primary(Some(&work_stream)) && s.keeps_stream_primary(None));
    assert!(s.keeps_task_primary(&task(Some(work_stream), None)));

    s.primary_streams.insert(trip_stream);
    s.primary_contexts.insert(travel_ctx);
    assert!(s.keeps_stream_primary(Some(&trip_stream)));
    assert!(!s.keeps_stream_primary(Some(&work_stream)) && !s.keeps_stream_primary(None));
    assert!(s.keeps_task_primary(&task(Some(trip_stream), None)));
    assert!(s.keeps_task_primary(&task(Some(work_stream), Some(travel_ctx))));
    assert!(s.keeps_task_primary(&task(None, Some(travel_ctx))));
    assert!(!s.keeps_task_primary(&task(Some(work_stream), None)));
    assert!(!s.keeps_task_primary(&task(None, None)));

    s.primary_streams.insert(crate::inbox_stream_ref());
    assert!(
        s.keeps_task_primary(&task(None, None)),
        "naming the Inbox keeps what has no stream"
    );
}

/// What a shift does not keep is set aside, but never a hard deadline whose
/// day has come where the reader is: that is not the shift's to hide.
#[test]
fn a_shift_never_sets_a_due_deadline_aside() {
    let work = eref(EntityKind::Stream, 2);
    let mut s = shift("Travel: Tokyo", utc(2026, 6, 10, 0, 0), None, None);
    let tokyo = TimeZone::get("Asia/Tokyo").unwrap();
    // 08:00 on the 13th in Tokyo.
    let now = utc(2026, 6, 12, 23, 0);
    let aside = |s: &Shift, due: Option<SunriseTime>, tz: &TimeZone| {
        s.sets_aside(Some(&work), &[], due.as_ref(), now, tz)
    };
    let on = |d| SunriseTime::AllDay {
        date: date(2026, 6, d),
    };
    assert!(!aside(&s, None, &tokyo), "it names nothing to keep");

    s.primary_streams.insert(eref(EntityKind::Stream, 1));
    assert!(aside(&s, None, &tokyo));
    assert!(aside(&s, Some(on(14)), &tokyo), "not due yet");
    assert!(!aside(&s, Some(on(12)), &tokyo), "late");
    assert!(!aside(&s, Some(on(13)), &tokyo), "due today");
    assert!(
        aside(&s, Some(on(13)), &TimeZone::UTC),
        "still the 12th there"
    );
    assert!(
        !aside(
            &s,
            Some(SunriseTime::instant(utc(2026, 6, 13, 9, 0))),
            &tokyo
        ),
        "due later today"
    );
}

/// The next change is the nearest start or end still ahead, a deleted
/// shift's never.
#[test]
fn the_next_change_is_the_nearest_edge_ahead() {
    let day = |d| utc(2026, 6, d, 0, 0);
    let trip = shift("Trip", day(1), Some(day(20)), None);
    let talk = shift("Conference", day(5), Some(day(8)), None);
    let gone = Shift {
        deleted: true,
        ..shift("Gone", day(6), None, None)
    };
    let all = [trip, talk, gone];
    assert_eq!(next_shift_change(&all, day(2)), Some(day(5)));
    assert_eq!(next_shift_change(&all, day(5)), Some(day(8)));
    assert_eq!(next_shift_change(&all, day(8)), Some(day(20)));
    assert_eq!(next_shift_change(&all, day(20)), None);
}

#[test]
fn a_stream_or_a_context_alone_gives_a_shift_focus() {
    let plain = shift("Work", utc(2026, 6, 1, 9, 0), None, None);
    let mut streams = plain.clone();
    streams.primary_streams = [eref(EntityKind::Stream, 1)].into();
    let mut contexts = plain.clone();
    contexts.primary_contexts = [eref(EntityKind::Context, 1)].into();
    assert!(!plain.has_focus());
    assert!(streams.has_focus());
    assert!(contexts.has_focus());
}
