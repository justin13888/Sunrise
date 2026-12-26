//! The search budget and the decision that a run broke it.
//!
//! `benches/fts.rs` measures and this judges. A bench target has no unit
//! tests, so a decision left there would be one no test reaches.

/// The p95 budget of a search over `tasks` tasks, in milliseconds
/// (`docs/10-cross-cutting/performance-budgets.md` §Search).
#[must_use]
pub fn search_budget_ms(tasks: usize) -> f64 {
    if tasks <= 10_000 {
        100.0
    } else {
        250.0
    }
}

/// The nearest-rank p95 of `samples`, or `None` when there are none.
#[must_use]
pub fn p95(samples: &[f64]) -> Option<f64> {
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = (sorted.len() * 95).div_ceil(100);
    sorted.get(rank.checked_sub(1)?).copied()
}

/// What is wrong with a bench run that measured each `(tasks, p95 in ms)`:
/// one line per size over its budget or with no p95, and one when no size ran.
/// Empty when the run is within budget. A p95 at the budget is within it.
///
/// Nothing measured is a failure, because a run that timed no search has not
/// shown that the budget holds.
#[must_use]
pub fn search_budget_failures(measured: &[(usize, Option<f64>)]) -> Vec<String> {
    if measured.is_empty() {
        return vec!["no size was measured".to_owned()];
    }
    measured
        .iter()
        .filter_map(|&(tasks, p95)| {
            let budget = search_budget_ms(tasks);
            match p95 {
                None => Some(format!("{tasks} tasks: no search was measured")),
                Some(ms) if ms > budget => {
                    Some(format!("{tasks} tasks: p95 {ms:.2} ms of {budget} ms"))
                }
                Some(_) => None,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_p95_over_the_budget_fails_and_names_its_size() {
        assert_eq!(
            search_budget_failures(&[(10_000, Some(100.01)), (100_000, Some(250.01))]),
            [
                "10000 tasks: p95 100.01 ms of 100 ms",
                "100000 tasks: p95 250.01 ms of 250 ms",
            ]
        );
    }

    #[test]
    fn a_p95_at_or_under_the_budget_passes() {
        for measured in [
            [(10_000, Some(100.0)), (100_000, Some(250.0))],
            [(10_000, Some(99.99)), (100_000, Some(249.99))],
        ] {
            assert_eq!(search_budget_failures(&measured), Vec::<String>::new());
        }
    }

    /// The larger vault's budget must not excuse the smaller one.
    #[test]
    fn each_size_is_held_to_its_own_budget() {
        assert_eq!(
            search_budget_failures(&[(10_000, Some(200.0)), (100_000, Some(200.0))]),
            ["10000 tasks: p95 200.00 ms of 100 ms"]
        );
    }

    #[test]
    fn a_run_that_measured_nothing_fails() {
        assert_eq!(search_budget_failures(&[]), ["no size was measured"]);
        assert_eq!(
            search_budget_failures(&[(10_000, p95(&[]))]),
            ["10000 tasks: no search was measured"]
        );
    }

    #[test]
    fn p95_is_the_nearest_rank_in_any_order() {
        let descending: Vec<f64> = (1..=100).rev().map(f64::from).collect();
        assert_eq!(p95(&descending), Some(95.0));
        assert_eq!(p95(&[7.0]), Some(7.0));
        assert_eq!(p95(&[]), None);
    }
}
