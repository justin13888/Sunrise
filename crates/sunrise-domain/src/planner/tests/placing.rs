//! Placing listed tasks (`AutoPlace`, `Spread`): the order they are taken in,
//! the bounds each is held to, what is left out, and what it costs.

use super::*;
use crate::constraint::WeekdaySet;
use crate::planner::place;

fn auto(tasks: Vec<EntityRef>) -> PlanIntent {
    PlanIntent::AutoPlace {
        tasks,
        day: D,
        not_before: None,
        pinned: Vec::new(),
    }
}

fn spread(tasks: Vec<EntityRef>) -> PlanIntent {
    PlanIntent::Spread { tasks, from: D }
}

fn day(n: i64) -> Date {
    D.checked_add(jiff::Span::new().days(n)).unwrap()
}

/// Seven days from `D`, each plannable from `wake` to `sleep`.
fn week(wake: i8, sleep: i8) -> PlanInputs {
    let days = spread_days(D).map(|d| plan_day(d, wake, sleep)).collect();
    inputs(ts(D, 6, 0), days)
}

fn waits_on(mut task: PlanTask, blocker: u8, end: Option<Timestamp>) -> PlanTask {
    task.blocked_by.push(PlanBlocker {
        task: tid(blocker),
        end,
    });
    task
}

fn due(mut task: PlanTask, at: Timestamp) -> PlanTask {
    task.hard_due = Some(at);
    task
}

fn busy(i: &mut PlanInputs, n: u8, from: Timestamp, to: Timestamp) {
    i.events.push(PlanEvent {
        id: eid(n),
        start: from,
        end: to,
        busy: true,
    });
}

fn constraint(severity: ConstraintSeverity) -> ScheduleConstraint {
    ScheduleConstraint {
        time_of_day: None,
        days_of_week: WeekdaySet::default(),
        date_range: None,
        at_place: Vec::new(),
        severity,
        unknown: crate::unknown::Unknowns::default(),
    }
}

fn hours(from: i8, to: i8, severity: ConstraintSeverity) -> ScheduleConstraint {
    ScheduleConstraint {
        time_of_day: Some(TimeOfDayRange::new(time(from, 0, 0, 0), time(to, 0, 0, 0))),
        ..constraint(severity)
    }
}

fn start_of(diff: &PlanDiff, n: u8) -> Timestamp {
    slot_of(
        &mv(diff, tid(n))
            .unwrap_or_else(|| panic!("{n} was not placed: {diff:#?}"))
            .after,
    )
    .0
}

fn why(diff: &PlanDiff, n: u8) -> UnplacedReason {
    let found = diff.unplaced.iter().find(|u| u.item == tid(n));
    found
        .unwrap_or_else(|| panic!("{n} was placed: {diff:#?}"))
        .reason
}

#[test]
fn a_blocker_is_placed_before_the_task_that_waits_on_it() {
    let mut i = base_day();
    i.tasks
        .extend([waits_on(ptask(1, None, 30), 2, None), ptask(2, None, 60)]);
    let diff = solve(&i, &auto(vec![tid(1), tid(2)])).unwrap();
    assert_eq!(start_of(&diff, 2), ts(D, 7, 0));
    assert_eq!(start_of(&diff, 1), ts(D, 8, 0));
    assert!(diff.violations.is_empty(), "{:#?}", diff.violations);
}

/// A blocker the day has no room for takes what waits on it out with it, and
/// so does one that is not listed and has no time ahead.
#[test]
fn a_task_waiting_on_one_with_no_time_ahead_is_not_placed() {
    let mut i = inputs(ts(D, 6, 0), vec![plan_day(D, 9, 11)]);
    i.tasks.extend([
        waits_on(ptask(1, None, 30), 2, None),
        ptask(2, None, 180),
        waits_on(ptask(3, None, 30), 9, None),
        waits_on(ptask(4, None, 30), 9, Some(ts(D, 5, 0))),
        waits_on(ptask(5, None, 30), 9, Some(ts(D, 10, 10))),
    ]);
    let diff = solve(&i, &auto((1..=5).map(tid).collect())).unwrap();
    assert_eq!(why(&diff, 2), UnplacedReason::NoRoom);
    assert_eq!(why(&diff, 1), UnplacedReason::WaitsOn(tid(2)));
    assert_eq!(why(&diff, 3), UnplacedReason::WaitsOn(tid(9)));
    assert_eq!(why(&diff, 4), UnplacedReason::WaitsOn(tid(9)));
    assert_eq!(start_of(&diff, 5), ts(D, 10, 15));
}

/// A merge can leave two tasks waiting on each other: neither has an order.
#[test]
fn tasks_waiting_on_each_other_are_left_out() {
    let mut i = base_day();
    i.tasks.extend([
        waits_on(ptask(1, None, 30), 2, None),
        waits_on(ptask(2, None, 30), 1, None),
        ptask(3, None, 30),
    ]);
    let diff = solve(&i, &auto(vec![tid(1), tid(2), tid(3)])).unwrap();
    assert_eq!(why(&diff, 1), UnplacedReason::WaitsOn(tid(2)));
    assert_eq!(why(&diff, 2), UnplacedReason::WaitsOn(tid(1)));
    assert_eq!(start_of(&diff, 3), ts(D, 7, 0));
}

#[test]
fn the_nearest_deadline_is_placed_first() {
    let mut i = base_day();
    let mut target = ptask(3, None, 60);
    target.target_due = Some(ts(D, 9, 0));
    i.tasks.extend([
        ptask(1, None, 60),
        due(ptask(2, None, 60), ts(D, 8, 0)),
        target,
    ]);
    let diff = solve(&i, &auto(vec![tid(1), tid(3), tid(2)])).unwrap();
    assert_eq!(start_of(&diff, 2), ts(D, 7, 0));
    assert_eq!(start_of(&diff, 3), ts(D, 8, 0));
    assert_eq!(start_of(&diff, 1), ts(D, 9, 0));
    assert!(diff.violations.is_empty(), "{:#?}", diff.violations);
}

/// The deadline of what waits on a blocker is the blocker's too.
#[test]
fn a_blocker_of_an_urgent_task_goes_before_a_less_urgent_one() {
    let mut i = base_day();
    i.tasks.extend([
        due(ptask(1, None, 60), ts(D, 10, 0)),
        ptask(2, None, 60),
        waits_on(due(ptask(3, None, 60), ts(D, 9, 0)), 2, None),
    ]);
    let diff = solve(&i, &auto(vec![tid(1), tid(2), tid(3)])).unwrap();
    let starts = [2, 3, 1].map(|n| start_of(&diff, n));
    assert_eq!(starts, [ts(D, 7, 0), ts(D, 8, 0), ts(D, 9, 0)]);
}

/// A target nobody can meet does not cost another task its deadline.
#[test]
fn a_target_gives_way_to_a_hard_deadline() {
    let mut i = base_day();
    let mut target = ptask(1, None, 60);
    target.target_due = Some(ts(D, 7, 30));
    i.tasks
        .extend([target, due(ptask(2, None, 60), ts(D, 8, 0))]);
    let diff = solve(&i, &auto(vec![tid(1), tid(2)])).unwrap();
    assert!(diff.unplaced.is_empty(), "{diff:#?}");
    assert_eq!(start_of(&diff, 2), ts(D, 7, 0));
    assert_eq!(start_of(&diff, 1), ts(D, 8, 0));
}

#[test]
fn a_deadline_ahead_is_never_passed_and_a_missed_one_holds_nothing_back() {
    let mut i = week(9, 17);
    busy(&mut i, 1, ts(D, 9, 0), ts(D, 17, 0));
    busy(&mut i, 2, ts(day(1), 9, 0), ts(day(1), 12, 0));
    i.tasks.extend([
        due(ptask(1, None, 60), ts(day(1), 12, 30)),
        due(ptask(2, None, 60), ts(D, 5, 0)),
        due(ptask(3, None, 60), midnight(day(1))),
    ]);
    let diff = solve(&i, &spread(vec![tid(1), tid(2), tid(3)])).unwrap();
    assert_eq!(why(&diff, 1), UnplacedReason::PastDeadline);
    assert_eq!(why(&diff, 3), UnplacedReason::PastDeadline);
    assert_eq!(start_of(&diff, 2), ts(day(1), 12, 0));
}

#[test]
fn a_hard_window_is_kept_and_a_soft_one_is_preferred() {
    let mut i = base_day();
    let mut hard = ptask(1, None, 60);
    hard.constraints = vec![hours(14, 15, ConstraintSeverity::Hard)];
    let mut soft = ptask(2, None, 60);
    soft.constraints = vec![hours(16, 18, ConstraintSeverity::Soft)];
    let mut full = ptask(3, None, 60);
    full.constraints = vec![hours(20, 21, ConstraintSeverity::Hard)];
    busy(&mut i, 1, ts(D, 19, 0), ts(D, 22, 0));
    i.tasks.extend([hard, soft, full]);
    let diff = solve(&i, &auto(vec![tid(1), tid(2), tid(3)])).unwrap();
    assert_eq!(start_of(&diff, 1), ts(D, 14, 0));
    assert_eq!(start_of(&diff, 2), ts(D, 16, 0));
    assert_eq!(why(&diff, 3), UnplacedReason::Constraint);

    // Nowhere in the day keeps the soft one: the first free slot will do.
    busy(&mut i, 2, ts(D, 15, 0), ts(D, 19, 0));
    let diff = solve(&i, &auto(vec![tid(2)])).unwrap();
    assert_eq!(start_of(&diff, 2), ts(D, 7, 0));
    assert!(diff.committable);
}

/// Nor does a soft window hold a task past its target.
#[test]
fn a_soft_window_after_the_target_is_not_waited_for() {
    let mut i = base_day();
    let mut t = ptask(1, None, 60);
    t.constraints = vec![hours(16, 18, ConstraintSeverity::Soft)];
    t.target_due = Some(ts(D, 12, 0));
    i.tasks.push(t);
    let diff = solve(&i, &auto(vec![tid(1)])).unwrap();
    assert_eq!(start_of(&diff, 1), ts(D, 7, 0));
}

/// What is on the grid already stays, and a blocker goes before it.
#[test]
fn a_blocker_is_placed_before_a_dependent_already_at_a_time() {
    let mut i = base_day();
    let mut blocker = ptask(1, None, 60);
    blocker.constraints = vec![hours(12, 18, ConstraintSeverity::Soft)];
    i.tasks
        .extend([blocker, waits_on(ptask(2, Some(at(D, 9, 0)), 60), 1, None)]);
    let diff = solve(&i, &auto(vec![tid(1)])).unwrap();
    assert_eq!(start_of(&diff, 1), ts(D, 7, 0));
    assert_eq!(diff.moves.len(), 1);
}

#[test]
fn a_spread_fills_each_day_and_lists_what_did_not_fit() {
    let mut i = week(9, 11);
    for n in 1..=15 {
        i.tasks.push(ptask(n, Some(SunriseTime::all_day(D)), 60));
    }
    let diff = solve(&i, &spread((1..=15).map(tid).collect())).unwrap();
    for n in 1..=14u8 {
        let want = ts(
            day(i64::from((n - 1) / 2)),
            9 + i8::try_from((n - 1) % 2).unwrap(),
            0,
        );
        assert_eq!(start_of(&diff, n), want, "{n}");
    }
    assert_eq!(why(&diff, 15), UnplacedReason::NoRoom);
    assert_eq!(diff.unplaced.len(), 1);
    assert!(diff.committable && !diff.truncated);
}

/// A deferral is never earlier than the plan it moves.
#[test]
fn a_spread_moves_nothing_earlier() {
    let mut i = week(9, 17);
    i.tasks.extend([
        ptask(1, Some(at(D, 15, 0)), 60),
        ptask(2, Some(SunriseTime::all_day(day(2))), 60),
        ptask(3, Some(SunriseTime::all_day(day(9))), 60),
        ptask(4, Some(at(day(9), 9, 0)), 60),
        ptask(5, Some(at(day(-3), 9, 0)), 60),
    ]);
    let diff = solve(&i, &spread((1..=5).map(tid).collect())).unwrap();
    assert_eq!(start_of(&diff, 1), ts(D, 16, 0));
    assert_eq!(start_of(&diff, 2), ts(day(2), 9, 0));
    assert_eq!(why(&diff, 3), UnplacedReason::PlannedLater);
    assert_eq!(why(&diff, 4), UnplacedReason::PlannedLater);
    assert_eq!(start_of(&diff, 5), ts(D, 9, 0));
}

/// A time the user chose is kept in the kind it was given in, and the others
/// go around it.
#[test]
fn a_pinned_task_goes_where_it_was_put() {
    let mut i = base_day();
    i.tasks.extend([
        ptask(1, None, 60),
        ptask(2, None, 60),
        waits_on(ptask(3, None, 30), 1, None),
    ]);
    let pinned = |pins: Vec<(u8, SunriseTime)>| PlanIntent::AutoPlace {
        tasks: vec![tid(1), tid(2), tid(3)],
        day: D,
        not_before: None,
        pinned: pins
            .into_iter()
            .map(|(n, at)| PlanPin { task: tid(n), at })
            .collect(),
    };
    let floating = SunriseTime::floating(dt(D, 7, 0));
    let diff = solve(&i, &pinned(vec![(1, floating.clone())])).unwrap();
    let PlanPosition::Slot { start, .. } = &mv(&diff, tid(1)).unwrap().after else {
        panic!("{diff:#?}");
    };
    assert_eq!(start, &floating);
    assert_eq!(start_of(&diff, 2), ts(D, 8, 0));
    assert_eq!(start_of(&diff, 3), ts(D, 9, 0));

    for bad in [
        vec![(9, at(D, 7, 0))],
        vec![(1, at(D, 7, 0)), (1, at(D, 8, 0))],
    ] {
        assert_eq!(solve(&i, &pinned(bad)), Err(PlanIntentError::BadList));
    }
}

/// What makes task `n` of a crowded day the kind being placed.
type Shape = fn(u16, &mut PlanTask);

/// A day that holds 500 tasks, and 500 more to place in it or over a week, in
/// every shape that makes a task cost more to place: each stays inside
/// `SEARCH_BUDGET`, counted in the starts looked at and not in time.
#[test]
fn five_hundred_tasks_are_placed_within_the_search_budget() {
    let id = |n: u16| {
        let mut b = [0u8; 16];
        b[0] = 1;
        b[14..].copy_from_slice(&n.to_be_bytes());
        EntityRef::new(EntityKind::Task, b)
    };
    let task = |n: u16, start: Option<SunriseTime>| PlanTask {
        id: id(n),
        ..ptask(0, start, 15)
    };
    let shapes: [(&str, Shape); 6] = [
        ("plain", |_, _| {}),
        ("due", |n, t| {
            t.hard_due = Some(ts(D, i8::try_from(8 + n % 14).unwrap(), 0));
        }),
        ("evenings if possible", |_, t| {
            t.constraints = vec![hours(21, 22, ConstraintSeverity::Soft)];
        }),
        ("evenings only", |_, t| {
            t.constraints = vec![hours(21, 22, ConstraintSeverity::Hard)];
        }),
        ("at a time", |n, t| {
            t.planned_at = Some(at(D, i8::try_from(7 + n % 16).unwrap(), 0));
        }),
        ("at a time, and due", |n, t| {
            let hour = i8::try_from(7 + n % 16).unwrap();
            t.planned_at = Some(at(D, hour, 0));
            t.hard_due = Some(ts(D, hour, 15));
        }),
    ];
    for (name, shape) in shapes {
        for spreads in [false, true] {
            let mut i = week(7, 23);
            for n in 0..500 {
                let minute = i8::try_from(n % 4).unwrap() * 15;
                let hour = i8::try_from(7 + n % 8).unwrap();
                i.tasks.push(task(n, Some(at(D, hour, minute))));
                let mut t = task(1000 + n, None);
                shape(n, &mut t);
                i.tasks.push(t);
            }
            let listed: Vec<EntityRef> = (1000..1500).map(id).collect();
            let intent = if spreads {
                spread(listed)
            } else {
                auto(listed)
            };
            let world = crate::planner::World::build(&i, &intent).unwrap();
            let placed = place::solve(&world, &intent).unwrap();
            assert!(!placed.truncated, "{name}, spread {spreads}");
            assert!(placed.evals <= SEARCH_BUDGET, "{name}: {}", placed.evals);
            // A budget unit is one task's walk over the 65 quarter hours a
            // day of 16 waking hours can start on (`evals_for`).
            assert!(
                placed.steps <= placed.evals as usize * 65,
                "{name}, spread {spreads}: {} starts looked at",
                placed.steps
            );
            assert_eq!(placed.slots.len(), 500);
        }
    }
}

/// A budget that runs out says so, and leaves the rest where they are.
#[test]
fn a_spent_budget_leaves_the_rest_and_says_so() {
    let mut i = base_day();
    i.search_budget = 2;
    i.tasks.extend((1..=4).map(|n| ptask(n, None, 30)));
    let diff = solve(&i, &auto((1..=4).map(tid).collect())).unwrap();
    assert_eq!(diff.moves.len(), 2);
    assert!(diff.truncated);
    assert_eq!(why(&diff, 3), UnplacedReason::NotSearched);
    assert_eq!(why(&diff, 4), UnplacedReason::NotSearched);
}

/// A block that began before the days being filled and ends after them takes
/// the whole of each: the middle day of a three-day block has no free time.
#[test]
fn a_block_that_spans_the_whole_day_is_busy() {
    let mut i = base_day();
    i.blocks
        .push(pblock(1, at(day(-1), 9, 0), at(day(1), 17, 0), true));
    i.tasks.push(ptask(1, None, 60));
    let diff = solve(&i, &auto(vec![tid(1)])).unwrap();
    assert_eq!(why(&diff, 1), UnplacedReason::NoRoom);
    // One over before the day, or that begins after it, takes nothing.
    i.blocks[0] = pblock(1, at(day(-1), 9, 0), at(D, 0, 0), true);
    i.blocks
        .push(pblock(2, at(day(1), 0, 0), at(day(1), 9, 0), true));
    let diff = solve(&i, &auto(vec![tid(1)])).unwrap();
    assert_eq!(start_of(&diff, 1), ts(D, 7, 0));
}

/// A listed task that finds no slot stays at its own time, so that time is
/// taken: another goes around it, whichever of the two is placed first.
#[test]
fn a_task_left_where_it_is_keeps_its_time() {
    for others in [[1, 2], [2, 1]] {
        let mut i = base_day();
        // No room for two hours, but it is planned at 07:00 and stays there.
        busy(&mut i, 1, ts(D, 10, 0), ts(D, 23, 0));
        i.tasks.extend([
            due(ptask(1, None, 60), ts(D, 22, 0)),
            due(ptask(2, Some(at(D, 7, 0)), 120), ts(D, 8, 0)),
        ]);
        let diff = solve(&i, &auto(others.map(tid).to_vec())).unwrap();
        assert_eq!(why(&diff, 2), UnplacedReason::PastDeadline);
        assert_eq!(start_of(&diff, 1), ts(D, 9, 0), "{others:?}");
    }
}

/// The same when the task that stays is found out only after others were given
/// its time, and when those take each other's.
#[test]
fn a_time_given_away_too_early_is_given_back() {
    let mut i = inputs(ts(D, 6, 0), vec![plan_day(D, 7, 12)]);
    i.tasks.extend([
        due(ptask(1, None, 60), ts(D, 10, 0)),
        due(ptask(2, None, 60), ts(D, 11, 0)),
        // The whole of the day, once nothing else is in it.
        ptask(3, Some(at(D, 7, 0)), 300),
        waits_on(ptask(4, None, 30), 3, None),
    ]);
    let diff = solve(&i, &auto((1..=4).map(tid).collect())).unwrap();
    assert_eq!(why(&diff, 3), UnplacedReason::NoRoom, "{diff:#?}");
    assert!(mv(&diff, tid(1)).is_none(), "{diff:#?}");
    assert!(mv(&diff, tid(2)).is_none(), "{diff:#?}");
    // It ends at noon, when the day does.
    assert_eq!(why(&diff, 4), UnplacedReason::NoRoom);
}

/// A task that stays at a time ahead is one to wait for.
#[test]
fn a_task_waits_for_a_blocker_left_where_it_is() {
    let mut i = base_day();
    i.tasks.extend([
        due(ptask(1, Some(at(D, 7, 0)), 120), ts(D, 8, 0)),
        waits_on(ptask(2, None, 30), 1, None),
    ]);
    let diff = solve(&i, &auto(vec![tid(1), tid(2)])).unwrap();
    assert_eq!(why(&diff, 1), UnplacedReason::PastDeadline);
    assert_eq!(start_of(&diff, 2), ts(D, 9, 0));
}

/// A spread too: a task it cannot move holds its time against the rest.
#[test]
fn a_spread_goes_around_a_task_it_leaves() {
    let mut i = week(9, 17);
    i.tasks.extend([
        ptask(1, Some(SunriseTime::all_day(D)), 60),
        due(ptask(2, Some(at(D, 9, 0)), 60), ts(D, 10, 0)),
    ]);
    let diff = solve(&i, &spread(vec![tid(1), tid(2)])).unwrap();
    assert_eq!(why(&diff, 2), UnplacedReason::PastDeadline);
    assert_eq!(start_of(&diff, 1), ts(D, 10, 0));
}

/// Whatever is listed, in whatever order and with however little budget, no
/// two tasks end at one time that were not there before.
#[test]
fn no_placed_task_lands_on_another() {
    for seed in 0..200u64 {
        let mut n = seed;
        let mut next = |below: u64| {
            n = n
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (n >> 33) % below
        };
        let mut i = week(9, 13);
        i.search_budget = if seed % 4 == 0 { 9 } else { SEARCH_BUDGET };
        for t in 1..=9u8 {
            let start = (next(3) > 0).then(|| {
                let hour = i8::try_from(9 + next(4)).unwrap();
                at(day(i64::try_from(next(2)).unwrap()), hour, 0)
            });
            let mut task = ptask(t, start, 30 * (1 + next(5)));
            if next(2) == 0 {
                let hour = i8::try_from(9 + next(5)).unwrap();
                task.hard_due = Some(ts(D, hour, 0));
            }
            if t > 1 && next(3) == 0 {
                let on = u8::try_from(1 + next(u64::from(t) - 1)).unwrap();
                task = waits_on(task, on, None);
            }
            i.tasks.push(task);
        }
        let listed: Vec<EntityRef> = (1..=9).map(tid).collect();
        let intent = if seed % 2 == 0 {
            spread(listed)
        } else {
            auto(listed)
        };
        let diff = solve(&i, &intent).unwrap();
        // Where each is once the plan is applied.
        let after = |n: u8| {
            let task = &i.tasks[usize::from(n) - 1];
            let moved = mv(&diff, tid(n)).map(|m| slot_of(&m.after));
            moved.or_else(|| {
                let start = task.planned_at.as_ref()?.resolve_in(&zone())?;
                let long = i64::try_from(task.estimate_s?).ok()?;
                Some((start, start + jiff::SignedDuration::from_secs(long)))
            })
        };
        for m in &diff.moves {
            let (s, e) = slot_of(&m.after);
            for other in (1..=9).filter(|n| tid(*n) != m.item) {
                let clear = after(other).is_none_or(|(os, oe)| oe <= s || e <= os);
                assert!(clear, "{seed}: {other} is under {:?}: {diff:#?}", m.item);
            }
            let task = i.tasks.iter().find(|t| t.id == m.item).unwrap();
            for b in &task.blocked_by {
                let on = (1..=9).find(|n| tid(*n) == b.task).unwrap();
                let end = after(on).map(|(_, end)| end);
                assert!(end.is_some_and(|end| end <= s), "{seed}: {diff:#?}");
            }
        }
    }
}
