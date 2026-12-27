//! Days with little room, or none: what a drop leaves overlapping, and which
//! blocks they are (#1541).

use super::*;
use proptest::prelude::*;

/// Half hours: the grid the generated days are laid out on.
const STEP: i64 = 1800;

/// 08:00 on [`D`] and `n` half hours.
fn half_hour(n: i64) -> SunriseTime {
    SunriseTime::instant(to_ts(ts(D, 8, 0).as_second() + n * STEP))
}

/// [`D`], plannable from 08:00 for `len` half hours, snapping to them.
fn short_day(len: i64) -> PlanInputs {
    let mut i = inputs(midnight(D), vec![plan_day(D, 8, 23)]);
    i.window[0].plannable.1 = to_ts(ts(D, 8, 0).as_second() + len * STEP);
    i.snap_s = u32::try_from(STEP).unwrap();
    i
}

fn drop_at(to_start: SunriseTime) -> PlanIntent {
    PlanIntent::MoveBlock {
        occurrence: None,
        block: bid(0),
        to_start,
    }
}

/// The items a diff makes overlap another, and what they overlap.
fn overlaps(diff: &PlanDiff) -> Vec<(EntityRef, EntityRef)> {
    diff.violations
        .iter()
        .filter(|v| v.introduced && matches!(v.rule, PlanRule::Overlaps | PlanRule::OverlapsFixed))
        .map(|v| (v.item, v.with.unwrap()))
        .collect()
}

#[test]
fn an_arrangement_where_everything_fits_is_found_before_a_block_is_left_overlapping() {
    let mut i = inputs(ts(D, 6, 0), vec![plan_day(D, 8, 12)]);
    i.window[0].plannable.1 = ts(D, 11, 30);
    i.blocks.push(pblock(0, at(D, 6, 0), at(D, 7, 30), false));
    i.blocks.push(pblock(1, at(D, 8, 0), at(D, 8, 30), false));
    i.blocks.push(pblock(2, at(D, 8, 30), at(D, 9, 30), false));
    i.blocks.push(pblock(3, at(D, 10, 30), at(D, 11, 0), true));
    let diff = solve(&i, &drop_at(at(D, 8, 0))).unwrap();
    let after = |n| slot_of(&mv(&diff, bid(n)).unwrap().after);
    assert_eq!(after(1), (ts(D, 11, 0), ts(D, 11, 30)), "{diff:#?}");
    assert_eq!(after(2), (ts(D, 9, 30), ts(D, 10, 30)), "{diff:#?}");
    assert!(diff.violations.is_empty(), "{diff:#?}");
}

/// The block under the drop fits only where another is, which has somewhere to
/// go: two moves, and leaving the first would be none.
#[test]
fn a_chain_of_moves_is_preferred_to_one_overlap() {
    let mut i = short_day(4);
    i.blocks
        .push(pblock(0, half_hour(-6), half_hour(-5), false));
    i.blocks.push(pblock(1, half_hour(0), half_hour(2), false));
    i.blocks.push(pblock(2, half_hour(2), half_hour(3), false));
    let diff = solve(&i, &drop_at(half_hour(0))).unwrap();
    assert_eq!(diff.moves.len(), 3, "{diff:#?}");
    assert!(diff.violations.is_empty(), "{diff:#?}");
}

#[test]
fn a_full_day_leaves_only_the_block_under_the_drop_overlapping() {
    let mut i = inputs(ts(D, 6, 0), vec![plan_day(D, 8, 11)]);
    i.blocks.push(pblock(0, at(D, 6, 0), at(D, 7, 0), false));
    i.blocks.push(pblock(1, at(D, 8, 0), at(D, 9, 0), false));
    i.blocks.push(pblock(2, at(D, 9, 0), at(D, 10, 0), false));
    i.blocks.push(pblock(3, at(D, 10, 0), at(D, 11, 0), false));
    let diff = solve(&i, &drop_at(at(D, 8, 0))).unwrap();
    assert_eq!(diff.moves.len(), 1, "only the drop moves: {diff:#?}");
    assert_eq!(overlaps(&diff), [(bid(0), bid(1)), (bid(1), bid(0))]);
    assert!(diff.committable && !diff.truncated, "{diff:#?}");
}

/// Of two blocks under the drop, the one with somewhere to go goes there.
#[test]
fn as_few_blocks_as_possible_are_left_overlapping() {
    let mut i = short_day(6);
    i.blocks
        .push(pblock(0, half_hour(-6), half_hour(-3), false));
    i.blocks.push(pblock(1, half_hour(0), half_hour(2), false));
    i.blocks.push(pblock(2, half_hour(2), half_hour(3), false));
    i.blocks.push(pblock(3, half_hour(4), half_hour(6), false));
    let diff = solve(&i, &drop_at(half_hour(0))).unwrap();
    assert_eq!(overlaps(&diff), [(bid(0), bid(1)), (bid(1), bid(0))]);
    assert_eq!(
        slot_of(&mv(&diff, bid(2)).unwrap().after).0,
        half_hour(3).resolve_in(&zone()).unwrap()
    );
}

/// A block closer to the drop than the gap has not made way for it.
#[test]
fn a_block_closer_than_the_gap_makes_way_where_there_is_room() {
    let mut i = short_day(8);
    i.min_gap_s = 1800;
    i.blocks
        .push(pblock(0, half_hour(-6), half_hour(-4), false));
    i.blocks.push(pblock(1, half_hour(2), half_hour(4), false));
    let diff = solve(&i, &drop_at(half_hour(0))).unwrap();
    assert_eq!(
        slot_of(&mv(&diff, bid(1)).unwrap().after).0,
        half_hour(3).resolve_in(&zone()).unwrap()
    );
}

#[test]
fn a_budget_spent_before_any_answer_moves_nothing_onto_anything() {
    let mut i = short_day(6);
    i.search_budget = 1;
    i.blocks
        .push(pblock(0, half_hour(-6), half_hour(-3), false));
    i.blocks.push(pblock(1, half_hour(0), half_hour(2), false));
    i.blocks.push(pblock(2, half_hour(3), half_hour(4), false));
    i.tasks.push(ptask(1, Some(half_hour(2)), 30));
    let diff = solve(&i, &drop_at(half_hour(0))).unwrap();
    assert!(diff.truncated && diff.committable, "{diff:#?}");
    assert_eq!(diff.moves.len(), 1, "{diff:#?}");
    assert_eq!(diff.unscheduled.len(), 1, "{diff:#?}");
    assert_eq!(overlaps(&diff), [(bid(0), bid(1)), (bid(1), bid(0))]);
}

/// Trying every slot of the day costs as much as the day has slots, so at a
/// fine snap a try takes that much more of the budget (#1561): a budget the
/// default snap does not use up is used up at five minutes and at one. The
/// nearest slots alone cost the same at any snap.
#[test]
fn a_finer_snap_uses_up_the_budget_as_fast_as_it_adds_slots() {
    let day = |snap_s, len| {
        let mut i = short_day(len);
        i.snap_s = snap_s;
        i.blocks
            .push(pblock(0, half_hour(-6), half_hour(-5), false));
        for n in 1..=3 {
            i.blocks.push(pblock(
                n,
                half_hour(i64::from(n) - 1),
                half_hour(i64::from(n)),
                false,
            ));
        }
        i
    };
    let truncated = |mut i: PlanInputs, budget| {
        i.search_budget = budget;
        solve(&i, &drop_at(half_hour(0))).unwrap().truncated
    };
    let least = |snap_s, len| {
        (1..SEARCH_BUDGET)
            .find(|&b| !truncated(day(snap_s, len), b))
            .unwrap()
    };
    // Three half hours of room for four blocks: every slot is looked at.
    let full = least(DEFAULT_SNAP_S, 3);
    assert!(least(300, 3) >= 3 * full);
    assert!(least(60, 3) >= 15 * full);
    // Room for all of them: the nearest slots do.
    let room = least(DEFAULT_SNAP_S, 8);
    assert_eq!((least(300, 8), least(60, 8)), (room, room));
}

/// A span in half hours from 08:00.
type Span = (i64, i64);

fn meet(a: Span, b: Span) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// The fewest of `flexible` any arrangement leaves under `drop`, trying every
/// slot of the day for every block. One may stay unless a moved block takes
/// its place.
fn fewest_overlapping(flexible: &[Span], fixed: &[Span], len: i64, drop: Span) -> usize {
    struct Oracle<'a> {
        flexible: &'a [Span],
        /// The fixed blocks and the drop.
        held: Vec<Span>,
        len: i64,
        drop: Span,
        best: usize,
    }
    impl Oracle<'_> {
        fn place(&mut self, placed: &mut Vec<Span>, left: usize) {
            if left >= self.best {
                return;
            }
            let Some(&old) = self.flexible.get(placed.len()) else {
                self.best = left;
                return;
            };
            let long = old.1 - old.0;
            for s in 0..=self.len - long {
                let new = (s, s + long);
                if new != old && !self.held.iter().chain(&*placed).any(|&o| meet(new, o)) {
                    placed.push(new);
                    self.place(placed, left);
                    placed.pop();
                }
            }
            let taken = placed
                .iter()
                .zip(self.flexible)
                .any(|(&now, &was)| now != was && meet(old, now));
            if !taken {
                placed.push(old);
                self.place(placed, left + usize::from(meet(old, self.drop)));
                placed.pop();
            }
        }
    }
    let mut oracle = Oracle {
        flexible,
        held: fixed.iter().copied().chain([drop]).collect(),
        len,
        drop,
        best: flexible.len() + 1,
    };
    oracle.place(&mut Vec::new(), 0);
    oracle.best
}

prop_compose! {
    /// A day of `len` half hours, the length of the block dropped and where,
    /// and up to five others: laid end to end with a hole here and there, or
    /// anywhere, over one another too. Each is fixed or not.
    fn arb_day()(
        len in 6i64..=11,
        drop in 1i64..=4,
        to in any::<prop::sample::Index>(),
        packed in prop::bool::weighted(0.7),
        blocks in prop::collection::vec(
            (prop_oneof![4 => Just(0i64), 1 => 1i64..=2], 0i64..11, 1i64..=3, prop::bool::weighted(0.2)),
            2..=5,
        ),
    ) -> (i64, Span, Vec<(Span, bool)>) {
        let mut next = 0;
        let mut out = Vec::new();
        for (hole, anywhere, long, fixed) in blocks {
            let s = if packed { next + hole } else { anywhere % (len - long + 1) };
            if s + long <= len {
                out.push(((s, s + long), fixed));
                next = s + long;
            }
        }
        let to = i64::try_from(to.index(usize::try_from(len - drop + 1).unwrap())).unwrap();
        (len, (to, to + drop), out)
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: sunrise_test_seed::proptest_cases(512),
        rng_seed: sunrise_test_seed::proptest_rng_seed(),
        ..ProptestConfig::default()
    })]

    /// The search against an exhaustive one: it leaves as few blocks under the
    /// drop as any arrangement does, and none where there is one with none.
    #[test]
    fn as_few_blocks_overlap_as_in_any_arrangement((len, drop, blocks) in arb_day()) {
        let mut i = short_day(len);
        i.blocks.push(pblock(0, half_hour(-10), half_hour(drop.1 - drop.0 - 10), false));
        for (n, &((s, e), fixed)) in blocks.iter().enumerate() {
            let n = u8::try_from(n + 1).unwrap();
            i.blocks.push(pblock(n, half_hour(s), half_hour(e), fixed));
        }
        let diff = solve(&i, &drop_at(half_hour(drop.0))).unwrap();
        let of = |fixed| -> Vec<Span> {
            blocks.iter().filter(|b| b.1 == fixed).map(|b| b.0).collect()
        };
        let fewest = fewest_overlapping(&of(false), &of(true), len, drop);
        let left = overlaps(&diff)
            .iter()
            .filter(|(item, with)| *item != bid(0) && *with == bid(0))
            .count();
        prop_assert!(!diff.truncated, "{diff:#?}");
        prop_assert_eq!(left, fewest, "{:#?}", diff);
    }

    /// Tasks, windows no task may leave, a gap and a budget that runs out: an
    /// overlap a drop makes is always between it and what it landed on, so
    /// nothing it did not reach is made to overlap, by a move or by staying.
    #[test]
    fn every_overlap_a_drop_makes_is_its_own(
        (len, drop, blocks) in arb_day(),
        kinds in prop::collection::vec(0u8..4, 5),
        gap in prop::sample::select(vec![0u32, 1800]),
        budget in prop::sample::select(vec![0, 1, 4, 16, SEARCH_BUDGET]),
    ) {
        let mut i = short_day(len);
        i.min_gap_s = gap;
        i.search_budget = budget;
        i.blocks.push(pblock(0, half_hour(-10), half_hour(drop.1 - drop.0 - 10), false));
        for (n, &((s, e), fixed)) in blocks.iter().enumerate() {
            let id = u8::try_from(n + 1).unwrap();
            if fixed || kinds[n] > 1 {
                i.blocks.push(pblock(id, half_hour(s), half_hour(e), fixed));
                continue;
            }
            let minutes = u64::try_from(e - s).unwrap() * 30;
            let mut t = ptask(id, Some(half_hour(s)), minutes);
            if kinds[n] == 1 {
                // It may start where it does and for an hour after.
                let from = time(8, 0, 0, 0) + jiff::Span::new().minutes(s * 30);
                t.constraints.push(constraints::hard_window(from, from + jiff::Span::new().hours(1)));
            }
            i.tasks.push(t);
        }
        let intent = drop_at(half_hour(drop.0));
        let diff = solve(&i, &intent).unwrap();
        prop_assert!(diff.committable, "{:#?}", diff);
        for (item, with) in overlaps(&diff) {
            prop_assert!(item == bid(0) || with == bid(0), "{item} on {with}: {diff:#?}");
        }
        for m in diff.moves.iter().filter(|m| m.role == MoveRole::Rippled) {
            prop_assert!(
                !diff.violations.iter().any(|v| {
                    v.item == m.item && matches!(v.rule, PlanRule::Overlaps | PlanRule::OverlapsFixed)
                }),
                "{:#?}", diff
            );
        }
        prop_assert!(solve(&apply(&i, &diff), &intent).unwrap().is_empty());
    }
}
