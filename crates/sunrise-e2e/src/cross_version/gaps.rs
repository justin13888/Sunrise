//! The violations the harness already knows about, each naming its issue.
//!
//! A violation an entry explains is an expected failure: it is reported, and
//! the property still passes. Anything else fails the property. Each entry
//! carries a fixed scenario that must still produce it, and
//! `baseline_known_gaps_still_reproduce` fails the day it stops doing so.
//!
//! A fix at `HEAD` does not remove an entry scoped to a baseline: a build that
//! has shipped never changes. The entry leaves when the matrix moves past that
//! baseline.

use super::future::FutureWrite;
use super::step::{Side, Step};
use super::violation::{Classified, Violation, Who};

/// One known way a baseline violates the invariant.
#[derive(Debug, Clone, Copy)]
pub struct KnownGap {
    /// The issue that tracks it.
    pub issue: u32,
    /// The baselines that have it, by full commit id. `HEAD` has none: a
    /// defect of its own is fixed, not listed.
    pub baselines: &'static [&'static str],
    /// What goes wrong, in one line.
    pub summary: &'static str,
    /// Whether this gap is what a violation shows.
    pub explains: fn(&Violation) -> bool,
    /// The fixed scenario that produces it.
    pub reproduction: fn() -> Vec<Step>,
}

/// The oldest build the invariant binds: `core-v0.2.0` (ADR-0083 §2).
pub const FLOOR: &str = "9b89787c39245e858aeb018a80ed92c88171f7e9";

/// Every expected failure. Ordered by issue.
pub const KNOWN_GAPS: &[KnownGap] = &[KnownGap {
    issue: 1463,
    baselines: &[FLOOR],
    summary: "the baseline refuses a newer schema's op whose payload it cannot decode, where \
              ADR-0083 §3 parks it",
    explains: |v| {
        matches!(
            v,
            Violation::Refused {
                who: Who::A,
                write: FutureWrite::Unreadable,
                corruption: true,
                ..
            }
        )
    },
    reproduction: || {
        vec![
            Step::Create {
                on: Side::A,
                title: 0,
                priority: None,
            },
            Step::Settle,
            Step::Future {
                task: 0,
                write: FutureWrite::Unreadable,
                first: Side::A,
            },
        ]
    },
}];

/// The gaps expected in a run against `baseline` (`None` for `HEAD` against
/// `HEAD`, which expects none).
#[must_use]
pub fn expected_gaps(baseline: Option<&str>) -> Vec<KnownGap> {
    KNOWN_GAPS
        .iter()
        .copied()
        .filter(|g| baseline.is_some_and(|b| g.baselines.contains(&b)))
        .collect()
}

/// Attribute each violation to the known gap that explains it, if any, for a
/// run against `baseline`.
#[must_use]
pub fn classify(baseline: Option<&str>, violations: Vec<Violation>) -> Vec<Classified> {
    let expected = expected_gaps(baseline);
    violations
        .into_iter()
        .map(|violation| {
            let issue = expected
                .iter()
                .find(|g| (g.explains)(&violation))
                .map(|g| g.issue);
            Classified { violation, issue }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_id::{EntityKind, EntityRef};

    fn refused(who: Who, write: FutureWrite) -> Violation {
        Violation::Refused {
            who,
            task: EntityRef::new(EntityKind::Task, [7; 16]),
            write,
            corruption: true,
            error: String::new(),
        }
    }

    /// An entry excuses its own violation on its own baseline, and nothing on
    /// `HEAD`, on another build, or of another shape.
    #[test]
    fn a_gap_explains_only_its_own_violation_on_its_own_baseline() {
        let issue = |baseline, v| classify(baseline, vec![v])[0].issue;
        let unreadable = || refused(Who::A, FutureWrite::Unreadable);
        assert_eq!(issue(Some(FLOOR), unreadable()), Some(1463));
        assert_eq!(issue(None, unreadable()), None);
        assert_eq!(issue(Some("0000"), unreadable()), None);
        assert_eq!(
            issue(Some(FLOOR), refused(Who::B, FutureWrite::Unreadable)),
            None
        );
        assert_eq!(
            issue(Some(FLOOR), refused(Who::A, FutureWrite::OpKind)),
            None
        );
    }
}
