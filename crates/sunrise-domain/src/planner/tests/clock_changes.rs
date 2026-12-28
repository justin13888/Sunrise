//! Blocks and tasks placed on the nights a clock changes: an end in the
//! second pass of a repeated hour, which no stored wall clock reads back as,
//! and one past a skipped hour (`docs/10-cross-cutting/time.md` §3, #1541).

use super::super::civil::{end_at, retime, second_passes};
use super::*;

const LORD_HOWE: &str = "Australia/Lord_Howe";
/// 01:00–02:00 happens twice in New York.
const NY_FALL: Date = date(2026, 11, 1);
/// 02:00–03:00 does not happen in New York.
const NY_SPRING: Date = date(2026, 3, 8);
/// 01:30–02:00 happens twice on Lord Howe.
const LH_FALL: Date = date(2026, 4, 5);
/// 02:00–02:30 does not happen on Lord Howe.
const LH_SPRING: Date = date(2026, 10, 4);

fn tz(name: &str) -> TimeZone {
    TimeZone::get(name).unwrap()
}

/// Both kinds of a wall clock: zoned in `name`, and floating.
fn kinds(name: &str) -> [impl Fn(Date, (i8, i8)) -> SunriseTime + '_; 2] {
    [true, false].map(|zoned| {
        move |d: Date, (h, m): (i8, i8)| {
            if zoned {
                SunriseTime::zoned(dt(d, h, m), name)
            } else {
                SunriseTime::floating(dt(d, h, m))
            }
        }
    })
}

/// The whole of civil day `d` for a reader in `name`, plannable throughout.
fn whole_day(d: Date, name: &str) -> PlanInputs {
    let start = |d: Date| tz(name).to_zoned(dt(d, 0, 0)).unwrap().timestamp();
    let day = (start(d), start(d.tomorrow().unwrap()));
    PlanInputs {
        zone: tz(name),
        ..inputs(
            day.0,
            vec![PlanDay {
                date: d,
                day,
                plannable: day,
            }],
        )
    }
}

fn move_block(n: u8, to_start: SunriseTime) -> PlanIntent {
    PlanIntent::MoveBlock {
        block: bid(n),
        occurrence: None,
        to_start,
    }
}

fn utc(s: &str) -> Timestamp {
    s.parse().unwrap()
}

/// A block of `minutes` at 09:00, moved to `to`, ends at `want`, for a zoned
/// and a floating block: no shorter than it was, longer by no more than the
/// time the night repeats, and at rest once committed.
#[test]
fn a_moved_block_is_stored_with_an_end_that_reads_back() {
    let cases = [
        // The end lands on the change itself, or in the second pass.
        (NY, NY_FALL, (1, 0), 60, (2, 0)),
        (NY, NY_FALL, (1, 30), 30, (2, 0)),
        (NY, NY_FALL, (0, 45), 75, (2, 0)),
        (NY, NY_FALL, (1, 30), 60, (2, 0)),
        (LORD_HOWE, LH_FALL, (1, 0), 60, (2, 0)),
        (LORD_HOWE, LH_FALL, (1, 30), 30, (2, 0)),
        (LORD_HOWE, LH_FALL, (1, 45), 30, (2, 0)),
        // The end is in the first pass, or past the second.
        (NY, NY_FALL, (0, 30), 60, (1, 30)),
        (NY, NY_FALL, (1, 0), 45, (1, 45)),
        (NY, NY_FALL, (1, 30), 90, (2, 0)),
        (NY, NY_FALL, (1, 30), 120, (2, 30)),
        (LORD_HOWE, LH_FALL, (1, 0), 45, (1, 45)),
        (LORD_HOWE, LH_FALL, (1, 30), 60, (2, 0)),
        // A skipped hour is stepped over, and the length kept exactly.
        (NY, NY_SPRING, (1, 30), 60, (3, 30)),
        (NY, NY_SPRING, (1, 0), 60, (3, 0)),
        (LORD_HOWE, LH_SPRING, (1, 30), 60, (3, 0)),
        (LORD_HOWE, LH_SPRING, (1, 30), 30, (2, 30)),
    ];
    for (name, d, to, minutes, want) in cases {
        for at in kinds(name) {
            let case = format!("{name} {to:?} + {minutes}: {:?}", at(d, to));
            let mut i = whole_day(d, name);
            let nine_to = |m: i8| at(d, (9 + m / 60, m % 60));
            i.blocks.push(pblock(
                1,
                at(d, (9, 0)),
                nine_to(i8::try_from(minutes).unwrap()),
                false,
            ));
            let intent = move_block(1, at(d, to));
            let diff = solve(&i, &intent).unwrap();
            let after = PlanPosition::Slot {
                start: at(d, to),
                end: at(d, want),
            };
            assert_eq!(diff.moves[0].after, after, "{case}");
            assert!(diff.committable && diff.violations.is_empty(), "{case}");
            let read = |t: SunriseTime| t.resolve_in(&i.zone).unwrap().as_second();
            let length = (read(at(d, want)) - read(at(d, to))) / 60;
            let repeated = if name == NY { 60 } else { 30 };
            assert!(
                (minutes..=minutes + repeated).contains(&length),
                "{case}: {length} minutes"
            );
            assert!(
                solve(&apply(&i, &diff), &intent).unwrap().is_empty(),
                "{case}"
            );
        }
    }
}

/// The rules read the end that is stored: 01:00–02:00 on the fall-back night
/// covers both passes, so a meeting in the second is in the way.
#[test]
fn a_lengthened_block_is_judged_by_its_stored_end() {
    let mut i = whole_day(NY_FALL, NY);
    i.blocks
        .push(pblock(1, at(NY_FALL, 9, 0), at(NY_FALL, 10, 0), false));
    i.events.push(PlanEvent {
        id: eid(1),
        start: utc("2026-11-01T06:30:00Z"),
        end: utc("2026-11-01T06:45:00Z"),
        busy: true,
    });
    let diff = solve(&i, &move_block(1, at(NY_FALL, 1, 0))).unwrap();
    assert!(
        diff.violations
            .iter()
            .any(|v| v.rule == PlanRule::OverlapsFixed && v.introduced),
        "{diff:#?}"
    );
}

/// A rippled block or an auto-placed task is never put where its stored
/// times would read as other ones: not starting in the second pass, and not
/// ending in it. The first slot past the repeated hour is taken instead.
#[test]
fn a_search_places_nothing_in_the_second_pass() {
    for (name, d, taken, want) in [
        // 01:30 would end as the clock goes back.
        (NY, NY_FALL, (1, 0), ((2, 0), (2, 30))),
        (LORD_HOWE, LH_FALL, (1, 0), ((2, 0), (2, 30))),
    ] {
        for at in kinds(name) {
            let mut i = whole_day(d, name);
            i.blocks
                .push(pblock(1, at(d, (9, 0)), at(d, (9, 30)), false));
            i.blocks
                .push(pblock(2, at(d, taken), at(d, (1, 30)), false));
            i.blocks.push(pblock(3, at(d, (0, 0)), at(d, taken), true));
            let diff = solve(&i, &move_block(1, at(d, taken))).unwrap();
            assert_eq!(
                mv(&diff, bid(2)).unwrap().after,
                PlanPosition::Slot {
                    start: at(d, want.0),
                    end: at(d, want.1)
                },
                "{name}: {diff:#?}"
            );

            i.tasks.push(ptask(1, Some(at(d, (12, 0))), 30));
            i.tasks.push(ptask(2, None, 30));
            for n in [1, 2] {
                let diff = solve(
                    &i,
                    &PlanIntent::AutoPlace {
                        tasks: vec![tid(n)],
                        day: d,
                        not_before: Some(at(d, (1, 45))),
                        pinned: Vec::new(),
                    },
                )
                .unwrap();
                let PlanPosition::Slot { start, end } = &mv(&diff, tid(n)).unwrap().after else {
                    panic!("{diff:#?}");
                };
                let read = |t: &SunriseTime| t.resolve_in(&i.zone).unwrap();
                assert_eq!(read(start), read(&at(d, (2, 0))), "{name}: {diff:#?}");
                assert_eq!(read(end), read(&at(d, (2, 30))), "{name}: {diff:#?}");
            }
        }
    }
}

/// A task stores no end, so its rules read the one its estimate gives, and
/// only the slot drawn for it runs to the end of the repeated hour.
#[test]
fn a_moved_task_keeps_its_estimate_and_draws_an_end_that_reads_back() {
    let mut i = whole_day(NY_FALL, NY);
    let mut t = ptask(1, Some(at(NY_FALL, 9, 0)), 60);
    t.hard_due = Some(utc("2026-11-01T06:30:00Z"));
    i.tasks.push(t);
    let intent = PlanIntent::MoveTask {
        task: tid(1),
        to: SlotTarget::At(at(NY_FALL, 1, 30)),
    };
    let diff = solve(&i, &intent).unwrap();
    let drawn = PlanPosition::Slot {
        start: at(NY_FALL, 1, 30),
        end: at(NY_FALL, 2, 0),
    };
    assert_eq!(diff.moves[0].after, drawn);
    assert!(diff.violations.is_empty(), "{diff:#?}");
    let i = apply(&i, &diff);
    assert!(solve(&i, &intent).unwrap().is_empty());
    let back = PlanIntent::MoveTask {
        task: tid(1),
        to: SlotTarget::At(at(NY_FALL, 9, 0)),
    };
    assert_eq!(solve(&i, &back).unwrap().moves[0].before, drawn);
}

/// A drag that moves the whole series ends its event where the moved series
/// will, by the wall clock; a drag of the one event keeps its elapsed length.
#[test]
fn an_event_dragged_with_its_series_keeps_its_wall_clock_length() {
    let after = |scope, from: ((i8, i8), (i8, i8)), to: (i8, i8)| {
        let t = |(h, m)| at(NY_FALL, h, m);
        let mut i = whole_day(NY_FALL, NY);
        i.blocks.push(PlanBlock {
            occurrence: Some("key".into()),
            ..pblock(1, t(from.0), t(from.1), false)
        });
        let diff = solve(
            &i,
            &PlanIntent::MoveBlock {
                block: bid(1),
                occurrence: Some(PlanOccurrence {
                    key: "key".into(),
                    scope,
                }),
                to_start: t(to),
            },
        )
        .unwrap();
        assert!(diff.committable, "{diff:#?}");
        match &diff.moves[0].after {
            PlanPosition::Slot { end, .. } => end.clone(),
            other => panic!("{other:?}"),
        }
    };
    let whole = [OccurrenceScope::All, OccurrenceScope::ThisAndFollowing];
    // 45 minutes to 01:30.
    let (from, to) = (((9, 0), (9, 45)), (1, 30));
    assert_eq!(after(OccurrenceScope::This, from, to), at(NY_FALL, 2, 0));
    for scope in whole {
        assert_eq!(after(scope, from, to), at(NY_FALL, 2, 15));
    }
    // 01:00–02:00 lasts two hours that night, and one on every other.
    let (from, to) = (((1, 0), (2, 0)), (9, 0));
    assert_eq!(after(OccurrenceScope::This, from, to), at(NY_FALL, 11, 0));
    for scope in whole {
        assert_eq!(after(scope, from, to), at(NY_FALL, 10, 0));
    }
}

/// An event dragged with its series from a time the night skips lands where it
/// was dropped, whatever time it was shown at: 02:15-03:00 is shown as
/// 03:15-03:00, which has no length, and 02:15-02:45 as 03:15-03:45. Dropped
/// back where it is shown, it stays where it is stored (#1576).
#[test]
fn a_series_dragged_out_of_the_skipped_hour_starts_where_it_was_dropped() {
    for (until, to, want) in [
        ((2, 45), (3, 30), ((3, 30), (4, 0))),
        ((2, 45), (10, 0), ((10, 0), (10, 30))),
        ((2, 45), (1, 45), ((1, 45), (2, 15))),
        ((3, 0), (10, 0), ((10, 0), (10, 45))),
        ((2, 45), (3, 15), ((2, 15), (2, 45))),
    ] {
        for scope in [OccurrenceScope::All, OccurrenceScope::ThisAndFollowing] {
            let t = |(h, m)| at(NY_SPRING, h, m);
            let mut i = whole_day(NY_SPRING, NY);
            i.blocks.push(PlanBlock {
                occurrence: Some("key".into()),
                ..pblock(1, t((2, 15)), t(until), false)
            });
            let intent = PlanIntent::MoveBlock {
                block: bid(1),
                occurrence: Some(PlanOccurrence {
                    key: "key".into(),
                    scope,
                }),
                to_start: t(to),
            };
            let diff = solve(&i, &intent).unwrap();
            assert!(diff.committable, "{to:?}: {diff:#?}");
            let after = PlanPosition::Slot {
                start: t(want.0),
                end: t(want.1),
            };
            match diff.moves.first() {
                Some(moved) => assert_eq!(moved.after, after, "{to:?}"),
                None => assert_eq!(want, ((2, 15), until), "{to:?}"),
            }
        }
    }
}

/// A block rippled in the last hour of the reader's day is not put where it
/// would end as its own zone's clock goes back: midnight in Mexico City on
/// 2026-11-01 is that instant in New York, and 90 minutes from 00:30 EDT to
/// it would be stored as 00:30–01:00. The nearest slot before is taken.
#[test]
fn a_ripple_ends_nothing_at_a_change_on_the_windows_last_instant() {
    let mexico = "America/Mexico_City";
    let day = date(2026, 10, 31);
    let ny = |h, m| at(NY_FALL, h, m);
    for (end, subject, want) in [
        // 90 minutes; the 21:30–22:30 drop leaves 22:30–24:00 free.
        (ny(1, 30), ((21, 30), 60), (at(day, 22, 0), at(day, 23, 30))),
        // 60 minutes; the 21:45–23:00 drop leaves 23:00–24:00 free.
        (ny(1, 0), ((21, 45), 75), (at(day, 22, 45), at(day, 23, 45))),
    ] {
        let mut i = whole_day(day, mexico);
        let here = |h, m| SunriseTime::zoned(dt(day, h, m), mexico);
        i.blocks.push(pblock(
            1,
            here(9, 0),
            here(9 + subject.1 / 60, subject.1 % 60),
            false,
        ));
        i.blocks.push(pblock(2, ny(0, 0), end, false));
        let (h, m) = subject.0;
        let diff = solve(&i, &move_block(1, here(h, m))).unwrap();
        assert!(diff.committable, "{diff:#?}");
        assert_eq!(
            mv(&diff, bid(2)).unwrap().after,
            PlanPosition::Slot {
                start: want.0,
                end: want.1
            }
        );
    }
}

/// A plannable window that opens before its planner day (the night before
/// ran later than this morning's wake) is searched whole, so a change there
/// counts too.
#[test]
fn a_ripple_reads_a_change_before_the_planner_day() {
    let mut i = whole_day(NY_FALL, NY);
    let (from, to) = i.window[0].day;
    let hour = |n: i64| Timestamp::from_second(from.as_second() + n * 3600).unwrap();
    // The day is from 02:00 EST, past the repeated hour, and wake is 01:00.
    i.window[0].day = (hour(3), to);
    i.window[0].plannable = (hour(1), hour(4));
    i.blocks
        .push(pblock(1, at(NY_FALL, 9, 0), at(NY_FALL, 10, 0), false));
    i.blocks
        .push(pblock(2, at(NY_FALL, 2, 0), at(NY_FALL, 2, 45), false));
    let diff = solve(&i, &move_block(1, at(NY_FALL, 2, 0))).unwrap();
    // 02:00–03:00 is taken and 01:15–02:00 EST reads as 01:15 EDT, so the
    // first pass is all that is left: 01:00–01:45 EDT.
    assert_eq!(
        mv(&diff, bid(2)).unwrap().after,
        PlanPosition::Slot {
            start: at(NY_FALL, 1, 0),
            end: at(NY_FALL, 1, 45)
        },
        "{diff:#?}"
    );
}

/// A block's edge dragged to an instant is written in the kind the edge has.
/// An end in the second pass runs to where the repeated hour finishes, so
/// the block is never shorter than it was dragged to; a start there reads as
/// the first pass, which makes it no shorter either.
#[test]
fn an_edge_dragged_into_the_second_pass_leaves_no_shorter_a_block() {
    let resize = |edge, to: &str| PlanIntent::ResizeBlock {
        block: bid(1),
        occurrence: None,
        edge,
        to: SunriseTime::instant(utc(to)),
    };
    for (name, d, edge, to, want) in [
        // 01:45 EDT and fifteen minutes more is 01:00 EST.
        (
            NY,
            NY_FALL,
            Edge::End,
            "2026-11-01T06:00:00Z",
            ((0, 30), (2, 0)),
        ),
        (
            NY,
            NY_FALL,
            Edge::End,
            "2026-11-01T06:45:00Z",
            ((0, 30), (2, 0)),
        ),
        // Outside the second pass the end is where it was dragged.
        (
            NY,
            NY_FALL,
            Edge::End,
            "2026-11-01T05:30:00Z",
            ((0, 30), (1, 30)),
        ),
        (
            NY,
            NY_FALL,
            Edge::End,
            "2026-11-01T07:00:00Z",
            ((0, 30), (2, 0)),
        ),
        (
            NY,
            NY_FALL,
            Edge::End,
            "2026-11-01T07:15:00Z",
            ((0, 30), (2, 15)),
        ),
        // 01:30 EST.
        (
            NY,
            NY_FALL,
            Edge::Start,
            "2026-11-01T06:30:00Z",
            ((1, 30), (1, 45)),
        ),
        (
            LORD_HOWE,
            LH_FALL,
            Edge::End,
            "2026-04-04T15:15:00Z",
            ((0, 30), (2, 0)),
        ),
    ] {
        for at in kinds(name) {
            let mut i = whole_day(d, name);
            i.blocks
                .push(pblock(1, at(d, (0, 30)), at(d, (1, 45)), false));
            let diff = solve(&i, &resize(edge, to)).unwrap();
            let after = PlanPosition::Slot {
                start: at(d, want.0),
                end: at(d, want.1),
            };
            assert!(diff.committable, "{name} {to}: {diff:#?}");
            assert_eq!(diff.moves[0].after, after, "{name} {to}");
            let i = apply(&i, &diff);
            assert!(solve(&i, &resize(edge, to)).unwrap().is_empty());
        }
    }
    // A reader in another zone drags a New York block's end by the instant.
    let mut i = whole_day(date(2026, 10, 31), "America/Mexico_City");
    i.blocks
        .push(pblock(1, at(NY_FALL, 0, 30), at(NY_FALL, 1, 0), false));
    let diff = solve(&i, &resize(Edge::End, "2026-11-01T06:00:00Z")).unwrap();
    assert_eq!(
        diff.moves[0].after,
        PlanPosition::Slot {
            start: at(NY_FALL, 0, 30),
            end: at(NY_FALL, 2, 0)
        }
    );
    // A block that stores instants keeps them, in either pass.
    let mut i = whole_day(NY_FALL, NY);
    let instant = |s| SunriseTime::instant(utc(s));
    i.blocks.push(pblock(
        1,
        instant("2026-11-01T04:30:00Z"),
        instant("2026-11-01T05:45:00Z"),
        false,
    ));
    let diff = solve(&i, &resize(Edge::End, "2026-11-01T06:15:00Z")).unwrap();
    assert_eq!(
        diff.moves[0].after,
        PlanPosition::Slot {
            start: instant("2026-11-01T04:30:00Z"),
            end: instant("2026-11-01T06:15:00Z")
        }
    );
}

/// Over every five minutes of each night: an instant is in a second pass
/// exactly when it does not read back, an end written for it always does, and
/// it is the instant itself or the end of the pass it was in.
#[test]
fn an_instant_reads_back_exactly_outside_a_second_pass() {
    for (name, d, repeats) in [
        (NY, NY_FALL, 1),
        (NY, NY_SPRING, 0),
        (LORD_HOWE, LH_FALL, 1),
        (LORD_HOWE, LH_SPRING, 0),
    ] {
        let zone = tz(name);
        let (from, to) = whole_day(d, name).window[0].day;
        let span = (from.as_second(), to.as_second());
        for at in kinds(name) {
            let kind = at(d, (9, 0));
            let passes = second_passes(&kind, span, &zone);
            assert_eq!(passes.len(), repeats, "{name}");
            let read = |t: &SunriseTime| t.resolve_in(&zone).unwrap().as_second();
            for x in (span.0..span.1).step_by(300) {
                let pass = passes.iter().find(|p| p.0 <= x && x < p.1);
                let back = read(&retime(&kind, x, &zone));
                assert_eq!(pass.is_none(), back == x, "{name} at {x}");
                let (end, e) = end_at(&kind, x, &zone);
                assert_eq!(e, pass.map_or(x, |p| p.1), "{name} at {x}");
                assert_eq!(read(&end), e, "{name} at {x}");
            }
        }
        let instant = SunriseTime::instant(from);
        assert!(second_passes(&instant, span, &zone).is_empty());
    }
}

/// The anchor goes as far as the event's stored times went, on the clock the
/// event has: in its own zone while the edit keeps the event's kind, and in the
/// event's new kind once the edit changes it.
#[test]
fn an_anchor_is_carried_by_the_distance_its_event_went() {
    let zone = tz(NY);
    let oct = date(2026, 10, 1);
    let floating = |d, h, m| SunriseTime::floating(dt(d, h, m));
    let berlin = |d, h| SunriseTime::zoned(dt(d, h, 0), "Europe/Berlin");
    let was = floating(NY_FALL, 9, 0);
    let go = |bound: &SunriseTime, was: &SunriseTime, now: &SunriseTime| {
        super::super::carried(bound, was, now, &zone)
    };
    assert_eq!(
        go(&floating(oct, 9, 0), &was, &floating(NY_FALL, 0, 30)),
        Some(floating(oct, 0, 30))
    );
    assert_eq!(
        go(&berlin(oct, 9), &berlin(NY_FALL, 9), &berlin(NY_FALL, 15)),
        Some(berlin(oct, 15))
    );
    // Berlin is six hours ahead that day and five the week before; every
    // event takes the clock time the form showed.
    assert_eq!(
        go(
            &berlin(date(2026, 10, 27), 9),
            &berlin(date(2026, 11, 3), 9),
            &floating(date(2026, 11, 3), 3, 0)
        ),
        Some(floating(date(2026, 10, 27), 3, 0))
    );
    // An event moved alone to another zone moves the series on its own clock.
    assert_eq!(
        go(&berlin(oct, 9), &was, &floating(NY_FALL, 10, 0)),
        Some(berlin(oct, 10))
    );
    let fixed = SunriseTime::instant(utc("2026-11-01T04:30:00Z"));
    assert_eq!(go(&was, &was, &fixed), None);
}

/// An edge of every event, dragged on a night the clock changes, is the clock
/// time it was dragged to, and the other edge keeps the one it stores. One
/// dragged into the second pass of a repeated hour lengthens no other night:
/// 01:00-02:00 cut to 01:30 EST lasts half an hour less.
#[test]
fn a_resized_series_takes_the_time_its_edge_was_dragged_to() {
    use Edge::{End, Start};
    let cases = [
        // 02:00 is shown as 03:00.
        (
            NY,
            NY_SPRING,
            ((1, 0), (2, 0)),
            End,
            "2026-03-08T07:15:00Z",
            ((1, 0), (3, 15)),
        ),
        // The start is shown at 03:15, and stays at 02:15.
        (
            NY,
            NY_SPRING,
            ((2, 15), (2, 45)),
            End,
            "2026-03-08T07:50:00Z",
            ((2, 15), (3, 50)),
        ),
        (
            NY,
            NY_SPRING,
            ((1, 0), (2, 0)),
            End,
            "2026-03-08T06:45:00Z",
            ((1, 0), (1, 45)),
        ),
        (
            NY,
            NY_SPRING,
            ((2, 15), (2, 45)),
            Start,
            "2026-03-08T07:00:00Z",
            // The end, before 03:00 as stored, is the 03:45 it was shown at.
            ((3, 0), (3, 45)),
        ),
        (
            LORD_HOWE,
            LH_SPRING,
            ((1, 0), (2, 0)),
            End,
            "2026-10-03T15:45:00Z",
            ((1, 0), (2, 45)),
        ),
        (
            NY,
            NY_FALL,
            ((1, 0), (2, 0)),
            End,
            "2026-11-01T06:30:00Z",
            ((1, 0), (1, 30)),
        ),
        (
            LORD_HOWE,
            LH_FALL,
            ((1, 0), (2, 0)),
            End,
            "2026-04-04T15:15:00Z",
            ((1, 0), (1, 45)),
        ),
    ];
    for (name, d, (from, until), edge, to, want) in cases {
        for scope in [OccurrenceScope::All, OccurrenceScope::ThisAndFollowing] {
            for at in kinds(name) {
                let mut i = whole_day(d, name);
                i.blocks.push(PlanBlock {
                    occurrence: Some("key".into()),
                    ..pblock(1, at(d, from), at(d, until), false)
                });
                let intent = PlanIntent::ResizeBlock {
                    block: bid(1),
                    occurrence: Some(PlanOccurrence {
                        key: "key".into(),
                        scope,
                    }),
                    edge,
                    to: SunriseTime::instant(utc(to)),
                };
                let diff = solve(&i, &intent).unwrap();
                assert!(diff.committable, "{name} {to}: {diff:#?}");
                let after = PlanPosition::Slot {
                    start: at(d, want.0),
                    end: at(d, want.1),
                };
                assert_eq!(diff.moves[0].after, after, "{name} {to}");
            }
        }
    }
}
