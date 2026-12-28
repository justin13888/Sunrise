use super::*;
use crate::constraint::{ConstraintSeverity, TimeOfDayRange};
use jiff::civil::{date, time, DateTime};

mod clock_changes;
mod clock_properties;
mod constraints;
mod crowded;
mod occurrences;
mod placing;
mod properties;

const NY: &str = "America/New_York";

fn zone() -> TimeZone {
    TimeZone::get(NY).unwrap()
}

fn rf(kind: EntityKind, n: u8) -> EntityRef {
    let mut b = [0u8; 16];
    b[0] = 1;
    b[15] = n;
    EntityRef::new(kind, b)
}

fn tid(n: u8) -> EntityRef {
    rf(EntityKind::Task, n)
}

fn bid(n: u8) -> EntityRef {
    rf(EntityKind::Block, n)
}

/// External events are named by any kind; the tests use blocks' ids from a
/// separate range.
fn eid(n: u8) -> EntityRef {
    rf(EntityKind::Block, 200 + n)
}

fn dt(d: Date, h: i8, m: i8) -> DateTime {
    d.to_datetime(time(h, m, 0, 0))
}

fn at(d: Date, h: i8, m: i8) -> SunriseTime {
    SunriseTime::zoned(dt(d, h, m), NY)
}

fn ts(d: Date, h: i8, m: i8) -> Timestamp {
    zone().to_zoned(dt(d, h, m)).unwrap().timestamp()
}

fn midnight(d: Date) -> Timestamp {
    zone().to_zoned(dt(d, 0, 0)).unwrap().timestamp()
}

/// The civil day, plannable from `wake` to `sleep` (hours; a sleep past 24
/// runs into the next morning).
fn plan_day(d: Date, wake: i8, sleep: i8) -> PlanDay {
    let next = d.tomorrow().unwrap();
    let day_end = if sleep > 24 {
        ts(next, sleep - 24, 0)
    } else {
        midnight(next)
    };
    let sleep_at = if sleep >= 24 {
        ts(next, sleep - 24, 0)
    } else {
        ts(d, sleep, 0)
    };
    PlanDay {
        date: d,
        day: (midnight(d), day_end),
        plannable: (ts(d, wake, 0), sleep_at),
    }
}

fn ptask(n: u8, start: Option<SunriseTime>, minutes: u64) -> PlanTask {
    PlanTask {
        id: tid(n),
        planned_at: start,
        estimate_s: Some(minutes * 60),
        target_due: None,
        hard_due: None,
        blocked_by: Vec::new(),
        constraints: Vec::new(),
        in_progress: false,
        closed: false,
        bound: false,
    }
}

fn pblock(n: u8, start: SunriseTime, end: SunriseTime, fixed: bool) -> PlanBlock {
    PlanBlock {
        id: bid(n),
        occurrence: None,
        starts_at: start,
        ends_at: end,
        fixed,
    }
}

fn inputs(now: Timestamp, window: Vec<PlanDay>) -> PlanInputs {
    PlanInputs {
        now,
        zone: zone(),
        window,
        tasks: Vec::new(),
        blocks: Vec::new(),
        events: Vec::new(),
        snap_s: DEFAULT_SNAP_S,
        default_task_duration_s: DEFAULT_TASK_DURATION_S,
        min_gap_s: 0,
        search_budget: SEARCH_BUDGET,
    }
}

const D: Date = date(2026, 11, 10);

fn base_day() -> PlanInputs {
    inputs(ts(D, 6, 0), vec![plan_day(D, 7, 23)])
}

fn mv(diff: &PlanDiff, id: EntityRef) -> Option<&PlanMove> {
    diff.moves.iter().find(|m| m.item == id)
}

fn slot_of(p: &PlanPosition) -> (Timestamp, Timestamp) {
    match p {
        PlanPosition::Slot { start, end } => (
            start.resolve_in(&zone()).unwrap(),
            end.resolve_in(&zone()).unwrap(),
        ),
        other => panic!("not a slot: {other:?}"),
    }
}

/// The inputs as they stand after `diff` is committed.
fn apply(inputs: &PlanInputs, diff: &PlanDiff) -> PlanInputs {
    let mut out = inputs.clone();
    let set = |out: &mut PlanInputs, id: EntityRef, p: &PlanPosition| {
        if let Some(t) = out.tasks.iter_mut().find(|t| t.id == id) {
            t.planned_at = match p {
                PlanPosition::Slot { start, .. } => Some(start.clone()),
                PlanPosition::Day(d) => Some(SunriseTime::all_day(*d)),
                PlanPosition::Unplanned => None,
            };
        }
        if let Some(b) = out.blocks.iter_mut().find(|b| b.id == id) {
            if let PlanPosition::Slot { start, end } = p {
                b.starts_at = start.clone();
                b.ends_at = end.clone();
            }
        }
    };
    for m in &diff.moves {
        set(&mut out, m.item, &m.after);
    }
    for u in &diff.unscheduled {
        set(&mut out, u.item, &PlanPosition::Day(u.day));
    }
    out
}

#[test]
fn a_moved_block_pushes_the_task_it_lands_on_to_the_nearest_free_slot() {
    let mut i = base_day();
    i.blocks.push(pblock(1, at(D, 9, 0), at(D, 10, 0), false));
    i.tasks.push(ptask(1, Some(at(D, 11, 0)), 30));
    let diff = solve(
        &i,
        &PlanIntent::MoveBlock {
            occurrence: None,
            block: bid(1),
            to_start: at(D, 11, 0),
        },
    )
    .unwrap();
    assert_eq!(diff.moves.len(), 2, "{diff:#?}");
    assert_eq!(diff.moves[0].item, bid(1));
    assert_eq!(diff.moves[0].role, MoveRole::Subject);
    assert_eq!(
        diff.moves[0].after,
        PlanPosition::Slot {
            start: at(D, 11, 0),
            end: at(D, 12, 0)
        }
    );
    let rippled = mv(&diff, tid(1)).unwrap();
    assert_eq!(rippled.role, MoveRole::Rippled);
    // 10:30 is half an hour away; 12:00, the first free slot after, is an
    // hour.
    assert_eq!(slot_of(&rippled.after), (ts(D, 10, 30), ts(D, 11, 0)));
    // Kept in its own kind.
    assert!(matches!(
        rippled.after,
        PlanPosition::Slot {
            start: SunriseTime::Zoned { .. },
            ..
        }
    ));
    assert!(diff.committable);
    assert!(diff.violations.is_empty(), "{:#?}", diff.violations);
}

#[test]
fn a_drop_where_the_subject_already_is_changes_nothing() {
    let mut i = base_day();
    i.blocks.push(pblock(1, at(D, 9, 0), at(D, 10, 0), true));
    i.tasks.push(ptask(1, Some(at(D, 9, 30)), 30));
    let diff = solve(
        &i,
        &PlanIntent::MoveBlock {
            occurrence: None,
            block: bid(1),
            to_start: at(D, 9, 0),
        },
    )
    .unwrap();
    assert!(diff.is_empty(), "{diff:#?}");
    // The overlap was there already; it is reported and not introduced.
    assert!(diff.violations.iter().all(|v| !v.introduced));
}

#[test]
fn a_fixed_event_never_moves_and_the_drop_onto_it_is_hard() {
    let mut i = base_day();
    i.events.push(PlanEvent {
        id: eid(1),
        start: ts(D, 10, 0),
        end: ts(D, 11, 0),
        busy: true,
    });
    i.tasks.push(ptask(1, Some(at(D, 8, 0)), 30));
    let diff = solve(
        &i,
        &PlanIntent::MoveTask {
            task: tid(1),
            to: SlotTarget::At(at(D, 10, 0)),
        },
    )
    .unwrap();
    assert_eq!(diff.moves.len(), 1);
    let v = &diff.violations[0];
    assert_eq!(
        (v.item, v.rule, v.severity, v.introduced, v.with),
        (
            tid(1),
            PlanRule::OverlapsFixed,
            PlanSeverity::Hard,
            true,
            Some(eid(1))
        )
    );
    // Hard, not Blocking: the user's drop is deliberate.
    assert!(diff.committable);
}

#[test]
fn a_free_event_is_never_in_the_way() {
    let mut i = base_day();
    i.events.push(PlanEvent {
        id: eid(1),
        start: ts(D, 10, 0),
        end: ts(D, 11, 0),
        busy: false,
    });
    i.tasks.push(ptask(1, Some(at(D, 8, 0)), 30));
    let diff = solve(
        &i,
        &PlanIntent::MoveTask {
            task: tid(1),
            to: SlotTarget::At(at(D, 10, 0)),
        },
    )
    .unwrap();
    assert!(diff.violations.is_empty(), "{:#?}", diff.violations);
}

#[test]
fn a_dependency_chain_ripples_in_order_and_breaks_nothing() {
    // A 09:00–10:00 blocks B 10:00–10:30, which blocks C 10:30–11:00. Moving
    // A to 10:00 must push B after 11:00 and C after B.
    let mut i = base_day();
    let mut a = ptask(1, Some(at(D, 9, 0)), 60);
    let mut b = ptask(2, Some(at(D, 10, 0)), 30);
    let mut c = ptask(3, Some(at(D, 10, 30)), 30);
    b.blocked_by.push(PlanBlocker {
        task: tid(1),
        end: Some(ts(D, 10, 0)),
    });
    c.blocked_by.push(PlanBlocker {
        task: tid(2),
        end: Some(ts(D, 10, 30)),
    });
    a.estimate_s = Some(3600);
    i.tasks.extend([a, b, c]);
    let diff = solve(
        &i,
        &PlanIntent::MoveTask {
            task: tid(1),
            to: SlotTarget::At(at(D, 10, 0)),
        },
    )
    .unwrap();
    let b_after = slot_of(&mv(&diff, tid(2)).unwrap().after);
    let c_after = slot_of(&mv(&diff, tid(3)).unwrap().after);
    assert!(b_after.0 >= ts(D, 11, 0), "{diff:#?}");
    assert!(c_after.0 >= b_after.1, "{diff:#?}");
    assert!(
        diff.violations
            .iter()
            .all(|v| v.severity < PlanSeverity::Hard),
        "{:#?}",
        diff.violations
    );
}

#[test]
fn nothing_is_placed_past_sleep_and_a_full_evening_unschedules() {
    // Plannable 07:00–23:00. The task sits 22:00–22:30 and the subject
    // takes 22:00–23:00; everything before is busy.
    let mut i = base_day();
    i.events.push(PlanEvent {
        id: eid(1),
        start: ts(D, 7, 0),
        end: ts(D, 22, 0),
        busy: true,
    });
    i.tasks.push(ptask(1, Some(at(D, 22, 0)), 30));
    i.blocks.push(pblock(1, at(D, 6, 0), at(D, 7, 0), false));
    let diff = solve(
        &i,
        &PlanIntent::MoveBlock {
            occurrence: None,
            block: bid(1),
            to_start: at(D, 22, 0),
        },
    )
    .unwrap();
    assert_eq!(diff.unscheduled.len(), 1, "{diff:#?}");
    assert_eq!(diff.unscheduled[0].reason, UnscheduleReason::NoRoomInDay);
}

/// A block has no no-time lane, so one with nowhere else to go stays where it
/// is and overlaps: a diff that unscheduled it could not be committed.
#[test]
fn a_block_with_no_room_in_its_day_stays_where_it_is() {
    let mut i = inputs(ts(D, 6, 0), vec![plan_day(D, 21, 23)]);
    i.blocks.push(pblock(1, at(D, 6, 0), at(D, 7, 30), false));
    i.blocks.push(pblock(2, at(D, 21, 0), at(D, 22, 0), false));
    let intent = PlanIntent::MoveBlock {
        occurrence: None,
        block: bid(1),
        to_start: at(D, 21, 0),
    };
    let diff = solve(&i, &intent).unwrap();
    assert!(diff.unscheduled.is_empty(), "{diff:#?}");
    assert_eq!(diff.moves.len(), 1, "{diff:#?}");
    assert!(diff.committable);
    assert!(
        diff.violations
            .iter()
            .any(|v| v.introduced && v.with.is_some()),
        "the overlap is reported: {diff:#?}"
    );
}

#[test]
fn a_sleep_past_midnight_is_part_of_the_day() {
    // Plannable 09:00 to 01:00 the next morning; the only free time is
    // 00:00–01:00, which still belongs to D.
    let mut i = inputs(ts(D, 6, 0), vec![plan_day(D, 9, 25)]);
    i.events.push(PlanEvent {
        id: eid(1),
        start: ts(D, 9, 0),
        end: ts(D, 23, 0),
        busy: true,
    });
    i.tasks.push(ptask(1, Some(at(D, 23, 0)), 30));
    i.blocks.push(pblock(1, at(D, 6, 0), at(D, 7, 0), false));
    let diff = solve(
        &i,
        &PlanIntent::MoveBlock {
            occurrence: None,
            block: bid(1),
            to_start: at(D, 23, 0),
        },
    )
    .unwrap();
    let next = D.tomorrow().unwrap();
    let after = slot_of(&mv(&diff, tid(1)).unwrap().after);
    assert_eq!(after, (ts(next, 0, 0), ts(next, 0, 30)), "{diff:#?}");
}

#[test]
fn a_rippled_task_moves_before_rather_than_past_its_hard_deadline() {
    let mut i = base_day();
    let mut t = ptask(1, Some(at(D, 11, 0)), 30);
    t.hard_due = Some(ts(D, 11, 45));
    i.tasks.push(t);
    i.blocks.push(pblock(1, at(D, 15, 0), at(D, 16, 0), false));
    let diff = solve(
        &i,
        &PlanIntent::MoveBlock {
            occurrence: None,
            block: bid(1),
            to_start: at(D, 11, 0),
        },
    )
    .unwrap();
    let after = slot_of(&mv(&diff, tid(1)).unwrap().after);
    assert_eq!(after, (ts(D, 10, 30), ts(D, 11, 0)), "{diff:#?}");
    assert!(diff.violations.is_empty());
}

#[test]
fn a_subject_dropped_after_its_hard_deadline_is_flagged_and_committable() {
    let mut i = base_day();
    let mut t = ptask(1, Some(at(D, 9, 0)), 30);
    t.hard_due = Some(ts(D, 12, 0));
    i.tasks.push(t);
    let diff = solve(
        &i,
        &PlanIntent::MoveTask {
            task: tid(1),
            to: SlotTarget::At(at(D, 13, 0)),
        },
    )
    .unwrap();
    assert!(diff.committable);
    assert!(diff
        .violations
        .iter()
        .any(|v| v.rule == PlanRule::AfterHardDeadline && v.introduced));
}

#[test]
fn a_dst_day_places_across_the_gap_in_wall_clock_terms() {
    // 2026-03-08: New York springs forward at 02:00. The day is 23 hours.
    let dst = date(2026, 3, 8);
    let mut i = inputs(ts(dst, 0, 0), vec![plan_day(dst, 0, 24)]);
    i.tasks.push(ptask(1, None, 60));
    let diff = solve(
        &i,
        &PlanIntent::AutoPlace {
            tasks: vec![tid(1)],
            day: dst,
            not_before: Some(at(dst, 1, 30)),
            pinned: Vec::new(),
        },
    )
    .unwrap();
    let m = mv(&diff, tid(1)).unwrap();
    let PlanPosition::Slot { start, end } = &m.after else {
        panic!("{m:?}");
    };
    assert_eq!(start, &at(dst, 1, 30));
    // One hour after 01:30 EST is 03:30 EDT.
    assert_eq!(end, &at(dst, 3, 30));
}

#[test]
fn a_floating_task_resolves_in_the_reader_zone() {
    let civil = dt(D, 9, 0);
    let mut i = base_day();
    i.tasks
        .push(ptask(1, Some(SunriseTime::floating(civil)), 30));
    i.events.push(PlanEvent {
        id: eid(1),
        start: ts(D, 9, 0),
        end: ts(D, 10, 0),
        busy: true,
    });
    // Read in New York the task overlaps the event, which is a fixed overlap
    // already there; read in Tokyo it is a different instant and does not.
    let ny = solve(
        &i,
        &PlanIntent::Unschedule {
            items: vec![tid(1)],
            keep: UnscheduleKeep::Day,
        },
    )
    .unwrap();
    assert_eq!(ny.moves[0].after, PlanPosition::Day(D));
    let mut tokyo = i.clone();
    tokyo.zone = TimeZone::get("Asia/Tokyo").unwrap();
    let diff = solve(
        &tokyo,
        &PlanIntent::MoveTask {
            task: tid(1),
            to: SlotTarget::At(at(D, 9, 0)),
        },
    )
    .unwrap();
    assert_eq!(
        mv(&diff, tid(1)).unwrap().before,
        PlanPosition::Slot {
            start: SunriseTime::floating(civil),
            end: SunriseTime::floating(dt(D, 9, 30)),
        }
    );
}

#[test]
fn bulk_defer_and_unschedule_write_days_and_clear_plans() {
    let mut i = base_day();
    i.window.push(plan_day(D.tomorrow().unwrap(), 7, 23));
    i.tasks.push(ptask(1, Some(at(D, 9, 0)), 30));
    i.tasks.push(ptask(2, Some(at(D, 10, 0)), 30));
    let to = D.tomorrow().unwrap();
    let diff = solve(
        &i,
        &PlanIntent::BulkDefer {
            tasks: vec![tid(2), tid(1)],
            to,
            place: false,
        },
    )
    .unwrap();
    assert_eq!(
        diff.moves.iter().map(|m| m.item).collect::<Vec<_>>(),
        vec![tid(1), tid(2)]
    );
    assert!(diff.moves.iter().all(|m| m.after == PlanPosition::Day(to)));
    let diff = solve(
        &i,
        &PlanIntent::Unschedule {
            items: vec![tid(1)],
            keep: UnscheduleKeep::Nothing,
        },
    )
    .unwrap();
    assert_eq!(diff.moves[0].after, PlanPosition::Unplanned);
}

#[test]
fn auto_place_fills_the_first_free_slots_in_order_and_leaves_the_rest_as_they_are() {
    let mut i = inputs(ts(D, 6, 0), vec![plan_day(D, 9, 11)]);
    i.events.push(PlanEvent {
        id: eid(1),
        start: ts(D, 9, 30),
        end: ts(D, 10, 0),
        busy: true,
    });
    i.tasks.push(ptask(1, None, 30));
    i.tasks.push(ptask(2, None, 60));
    i.tasks.push(ptask(3, None, 30));
    let diff = solve(
        &i,
        &PlanIntent::AutoPlace {
            tasks: vec![tid(2), tid(1), tid(3)],
            day: D,
            not_before: None,
            pinned: Vec::new(),
        },
    )
    .unwrap();
    // 2 (an hour) cannot fit 09:00–09:30, so it takes 10:00–11:00; 1 takes
    // 09:00; 3 has no room left.
    assert_eq!(
        slot_of(&mv(&diff, tid(2)).unwrap().after),
        (ts(D, 10, 0), ts(D, 11, 0))
    );
    assert_eq!(
        slot_of(&mv(&diff, tid(1)).unwrap().after),
        (ts(D, 9, 0), ts(D, 9, 30))
    );
    assert!(diff.unscheduled.is_empty());
    assert!(mv(&diff, tid(3)).is_none());
    assert_eq!(
        diff.unplaced,
        vec![PlanUnplaced {
            item: tid(3),
            reason: UnplacedReason::NoRoom
        }]
    );
}

#[test]
fn a_resize_that_inverts_the_block_is_blocking() {
    let mut i = base_day();
    i.blocks.push(pblock(1, at(D, 9, 0), at(D, 10, 0), true));
    let diff = solve(
        &i,
        &PlanIntent::ResizeBlock {
            occurrence: None,
            block: bid(1),
            edge: Edge::End,
            to: at(D, 8, 0),
        },
    )
    .unwrap();
    assert!(!diff.committable);
    assert_eq!(diff.violations[0].rule, PlanRule::Invalid);
}

#[test]
fn a_resize_keeps_the_other_edge_and_ripples_the_task_it_now_covers() {
    let mut i = base_day();
    i.blocks.push(pblock(1, at(D, 9, 0), at(D, 10, 0), false));
    i.tasks.push(ptask(1, Some(at(D, 10, 0)), 30));
    let diff = solve(
        &i,
        &PlanIntent::ResizeBlock {
            occurrence: None,
            block: bid(1),
            edge: Edge::End,
            to: at(D, 10, 30),
        },
    )
    .unwrap();
    assert!(diff.committable, "{diff:#?}");
    let block = mv(&diff, bid(1)).unwrap();
    assert_eq!(block.role, MoveRole::Subject);
    // The start is the block's own, kind and all; the end is the drop.
    assert_eq!(
        block.after,
        PlanPosition::Slot {
            start: at(D, 9, 0),
            end: at(D, 10, 30)
        }
    );
    let rippled = mv(&diff, tid(1)).unwrap();
    assert_eq!(rippled.role, MoveRole::Rippled);
    // 10:30 is half an hour away; 08:30, the nearest free slot before, is
    // an hour and a half.
    assert_eq!(slot_of(&rippled.after), (ts(D, 10, 30), ts(D, 11, 0)));
    let after = apply(&i, &diff);
    assert!(solve(
        &after,
        &PlanIntent::ResizeBlock {
            occurrence: None,
            block: bid(1),
            edge: Edge::End,
            to: at(D, 10, 30),
        },
    )
    .unwrap()
    .is_empty());

    // The start edge keeps the end, and a drop that covers nothing moves
    // only the block.
    let diff = solve(
        &i,
        &PlanIntent::ResizeBlock {
            occurrence: None,
            block: bid(1),
            edge: Edge::Start,
            to: at(D, 8, 0),
        },
    )
    .unwrap();
    assert_eq!(diff.moves.len(), 1, "{diff:#?}");
    assert_eq!(
        diff.moves[0].after,
        PlanPosition::Slot {
            start: at(D, 8, 0),
            end: at(D, 10, 0)
        }
    );
    assert!(diff.committable);
}
#[test]
fn intents_naming_the_wrong_thing_are_refused() {
    let i = base_day();
    assert_eq!(
        solve(
            &i,
            &PlanIntent::MoveTask {
                task: bid(1),
                to: SlotTarget::Day(D),
            }
        ),
        Err(PlanIntentError::WrongKind(bid(1)))
    );
    assert_eq!(
        solve(
            &i,
            &PlanIntent::MoveTask {
                task: tid(9),
                to: SlotTarget::Day(D),
            }
        ),
        Err(PlanIntentError::Unknown(tid(9)))
    );
    assert_eq!(
        solve(
            &i,
            &PlanIntent::BulkDefer {
                tasks: Vec::new(),
                to: D,
                place: false,
            }
        ),
        Err(PlanIntentError::BadList)
    );
}

#[test]
fn a_past_item_is_fixed() {
    let mut i = base_day();
    i.now = ts(D, 12, 0);
    i.tasks.push(ptask(1, Some(at(D, 11, 0)), 120));
    i.blocks.push(pblock(1, at(D, 15, 0), at(D, 16, 0), false));
    let diff = solve(
        &i,
        &PlanIntent::MoveBlock {
            occurrence: None,
            block: bid(1),
            to_start: at(D, 12, 0),
        },
    )
    .unwrap();
    assert!(mv(&diff, tid(1)).is_none());
    assert!(diff
        .violations
        .iter()
        .any(|v| v.item == bid(1) && v.rule == PlanRule::OverlapsFixed));
}

#[test]
fn violations_order_by_severity_desc_then_item_rule_with() {
    let v = |item, rule, severity, with| PlanViolation {
        item,
        rule,
        severity,
        introduced: false,
        with,
    };
    let low = v(tid(1), PlanRule::Overlaps, PlanSeverity::Soft, None);
    let high = v(tid(9), PlanRule::Invalid, PlanSeverity::Blocking, None);
    let item_a = v(tid(1), PlanRule::Overlaps, PlanSeverity::Hard, None);
    let item_b = v(tid(2), PlanRule::OverlapsFixed, PlanSeverity::Hard, None);
    let rule_a = v(tid(3), PlanRule::OverlapsFixed, PlanSeverity::Hard, None);
    let rule_b = v(tid(3), PlanRule::Overlaps, PlanSeverity::Hard, None);
    let with_none = v(tid(4), PlanRule::Overlaps, PlanSeverity::Hard, None);
    let with_some = v(tid(4), PlanRule::Overlaps, PlanSeverity::Hard, Some(tid(1)));
    let mut got = vec![
        low.clone(),
        with_some.clone(),
        rule_b.clone(),
        item_b.clone(),
        high.clone(),
        with_none.clone(),
        rule_a.clone(),
        item_a.clone(),
    ];
    got.sort_by(PlanViolation::order);
    let mut by_rule = [rule_a, rule_b];
    by_rule.sort_by_key(|a| a.rule);
    let expected = vec![
        high,
        item_a,
        item_b,
        by_rule[0].clone(),
        by_rule[1].clone(),
        with_none,
        with_some,
        low,
    ];
    assert_eq!(got, expected);
}
