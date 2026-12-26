//! Drops on days with little room or none, committed: what is stored is what
//! was previewed, and only what the drop landed on overlaps it (#1541).

use super::*;
use proptest::prelude::*;

const DAY: jiff::civil::Date = jiff::civil::date(2026, 3, 4);

/// The time `n` half hours into [`DAY`].
fn half_hour(n: i64) -> SunriseTime {
    let minutes = jiff::Span::new().minutes(n * 30);
    SunriseTime::floating(DAY.at(0, 0, 0, 0).checked_add(minutes).unwrap())
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: sunrise_test_seed::proptest_cases(64),
        rng_seed: sunrise_test_seed::proptest_rng_seed(),
        ..ProptestConfig::default()
    })]

    /// The day is laid end to end from midnight with a hole here and there:
    /// fixed blocks, flexible ones and tasks.
    #[test]
    fn a_commit_on_a_crowded_day_stores_the_preview(
        items in prop::collection::vec(
            (prop_oneof![4 => Just(0i64), 1 => 1i64..=2], 1i64..=6, 0u8..6),
            8..20,
        ),
        long in 1i64..=6,
        to in 0i64..42,
    ) {
        let e = engine();
        let mut db = db();
        let flexible = || Some(BlockKind::Flexible);
        let dragged = block_of_kind(&e, &mut db, half_hour(-20), half_hour(long - 20), flexible(), None);
        let (mut blocks, mut tasks) = (vec![dragged], Vec::new());
        let mut next = 0;
        for (hole, long, kind) in items {
            let s = next + hole;
            next = s + long;
            if next > 48 {
                break;
            }
            if kind == 0 {
                let minutes = u64::try_from(long).unwrap() * 30;
                tasks.push(planned_task(&e, &mut db, "task", half_hour(s), minutes));
            } else {
                let kind = if kind == 1 { Some(BlockKind::Fixed) } else { flexible() };
                blocks.push(block_of_kind(&e, &mut db, half_hour(s), half_hour(next), kind, None));
            }
        }
        let bounds = |db: &Db, id| {
            let b = read_block_row(db, id);
            PlanPosition::Slot { start: b.starts_at, end: b.ends_at }
        };
        let plan = |db: &Db, id| task_of(&e, db, id).planned_at;
        let blocks: Vec<_> = blocks.into_iter().map(|id| (id, bounds(&db, id))).collect();
        let tasks: Vec<_> = tasks.into_iter().map(|id| (id, plan(&db, id))).collect();
        let intent = PlanIntent::MoveBlock {
            block: dragged,
            occurrence: None,
            to_start: half_hour(to),
        };
        let diff = e.plan_preview(&db, &intent, NOW_MS).unwrap();
        prop_assert!(diff.committable, "{:#?}", diff);
        for v in diff.violations.iter().filter(|v| v.introduced) {
            prop_assert!(v.item == dragged || v.with == Some(dragged), "{:#?}", diff);
        }
        e.plan_apply(&mut db, &diff, NOW_MS).unwrap();
        let moved = |id| diff.moves.iter().find(|m| m.item == id).map(|m| m.after.clone());
        for (id, was) in blocks {
            prop_assert_eq!(bounds(&db, id), moved(id).unwrap_or(was));
        }
        for (id, was) in tasks {
            let expected = match (moved(id), diff.unscheduled.iter().find(|u| u.item == id)) {
                (Some(PlanPosition::Slot { start, .. }), None) => Some(start),
                (None, Some(u)) => Some(SunriseTime::all_day(u.day)),
                (None, None) => was,
                other => panic!("moved and unscheduled: {other:?}"),
            };
            prop_assert_eq!(plan(&db, id), expected);
        }
        prop_assert!(e.plan_preview(&db, &intent, NOW_MS).unwrap().is_empty());
    }
}
