//! Merging a vault across client versions never breaks and never loses data
//! (#326, ADR-0057, `docs/02-domain/schema-versioning.md` §Compatibility
//! testing).
//!
//! Two runs of one property over generated scenarios:
//!
//! - **baseline against `HEAD`** — replica A is `sunrise-core` as a pinned
//!   commit had it, in the driver process `SUNRISE_BASELINE_DRIVER` names. Ignored
//!   by a plain `cargo test`, because the driver is built from another tree;
//!   the `Cross-version merge` CI job builds it and runs this with
//!   `--ignored`. Without the variable the ignored tests fail rather than pass
//!   vacuously.
//! - **`HEAD` against `HEAD`** — the control. It runs everywhere, and it is
//!   what keeps the harness honest: the reference the model computes has to be
//!   the one `HEAD` produces, so the only violations a `HEAD`-only run may show
//!   are `HEAD`'s own.
//!
//! Beside the property, fixed scenarios each run in both modes: the ones that
//! once broke an older baseline, two devices editing different fields of one
//! task, a snapshot and a compaction crossing the two builds, a snoozed
//! notification crossing a build that has none, and a device of the baseline
//! reinstated by one of `HEAD`, with and without keys a revoked device planted.
//!
//! A violation a known gap explains is an expected failure naming its issue;
//! the table is `sunrise_e2e::cross_version::gaps::KNOWN_GAPS`. Each gap also
//! has a fixed scenario below that must still reproduce it, so an entry cannot
//! outlive its defect.

#![allow(clippy::missing_panics_doc)]

use std::path::PathBuf;
use std::sync::Mutex;

use proptest::prelude::*;
use sunrise_e2e::cross_version::baseline::DRIVER_ENV;
use sunrise_e2e::cross_version::events::install_event_capture;
use sunrise_e2e::cross_version::future::{FutureWrite, STAMP_LEAD_MS};
use sunrise_e2e::cross_version::gaps::expected_gaps;
use sunrise_e2e::cross_version::{
    incomplete_pin_crossing, reinstatement_crossing, run_with_stamp_lead, snapshot_crossing,
    snooze_crossing, Mode, Planted, Report, Side, Step,
};

/// One run at a time in this binary: the `HEAD` cores share one captured log,
/// and a run reads it as its own.
static SERIAL: Mutex<()> = Mutex::new(());

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("runtime")
}

fn execute(mode: &Mode, steps: &[Step]) -> Report {
    execute_with_stamp_lead(mode, steps, STAMP_LEAD_MS)
}

fn execute_with_stamp_lead(mode: &Mode, steps: &[Step], lead_ms: u64) -> Report {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert!(
        install_event_capture(),
        "another subscriber owns this process's log, so HEAD-side corruption would go unseen"
    );
    runtime().block_on(run_with_stamp_lead(mode, steps, lead_ms))
}

fn baseline_mode() -> Mode {
    let path = std::env::var_os(DRIVER_ENV).unwrap_or_else(|| {
        panic!(
            "{DRIVER_ENV} is not set. Build the driver with \
             `crates/sunrise-e2e/baseline-driver/build-baseline.sh <ref>` (the refs are \
             the `cross-version` job's matrix in .github/workflows/ci.yml) and point \
             {DRIVER_ENV} at the path it prints."
        )
    });
    Mode::Baseline(PathBuf::from(path))
}

fn describe(report: &Report) -> String {
    use std::fmt::Write as _;
    let mut out = format!("baseline {:?}\n", report.baseline);
    for c in &report.violations {
        let _ = match c.issue {
            Some(issue) => writeln!(out, "  expected (#{issue}): {:?}", c.violation),
            None => writeln!(out, "  UNEXPLAINED: {:?}", c.violation),
        };
    }
    out
}

fn side() -> impl Strategy<Value = Side> {
    prop_oneof![Just(Side::A), Just(Side::B)]
}

fn future_write() -> impl Strategy<Value = FutureWrite> {
    proptest::sample::select(FutureWrite::ALL.to_vec())
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        3 => (side(), any::<u8>(), proptest::option::of(1u8..=5))
            .prop_map(|(on, title, priority)| Step::Create { on, title, priority }),
        3 => (side(), any::<usize>(), any::<u8>())
            .prop_map(|(on, task, title)| Step::SetTitle { on, task, title }),
        2 => (side(), any::<usize>(), proptest::option::of(1u8..=5))
            .prop_map(|(on, task, priority)| Step::SetPriority { on, task, priority }),
        1 => (side(), any::<usize>()).prop_map(|(on, task)| Step::Delete { on, task }),
        2 => (any::<usize>(), future_write(), side())
            .prop_map(|(task, write, first)| Step::Future { task, write, first }),
        2 => Just(Step::Settle),
    ]
}

/// A scenario always starts with a task on each side and a settle, so the
/// steps that follow have something to act on.
fn scenario() -> impl Strategy<Value = Vec<Step>> {
    proptest::collection::vec(step(), 1..14).prop_map(|rest| {
        let mut steps = vec![
            Step::Create {
                on: Side::A,
                title: 0,
                priority: None,
            },
            Step::Create {
                on: Side::B,
                title: 1,
                priority: Some(3),
            },
            Step::Settle,
        ];
        steps.extend(rest);
        steps
    })
}

/// How many cases a property runs: `SUNRISE_CROSS_VERSION_CASES`, else
/// `default`. Each case boots a relay and three vaults, so the default is
/// small and CI raises it where it has the minutes.
fn cases(default: u32) -> u32 {
    std::env::var("SUNRISE_CROSS_VERSION_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

proptest! {
    // `Direct`, not the `SourceParallel` default: nothing above a `tests/` file
    // holds a `lib.rs` or `main.rs`, so the default warns and drops the
    // counterexample beside this source instead. See
    // docs/10-cross-cutting/testing.md section 2.
    #![proptest_config(ProptestConfig {
        cases: cases(4),
        max_shrink_iters: 64,
        rng_seed: sunrise_test_seed::proptest_rng_seed(),
        failure_persistence: Some(Box::new(
            proptest::test_runner::FileFailurePersistence::Direct(
                "proptest-regressions/tests/cross_version_convergence.txt",
            ),
        )),
        ..ProptestConfig::default()
    })]

    /// The control: `HEAD` against `HEAD` merges with no violation but
    /// `HEAD`'s own known gaps.
    #[test]
    fn head_and_head_merge_without_loss_or_break(steps in scenario()) {
        let report = execute(&Mode::HeadOnly, &steps);
        prop_assert!(report.unexplained().is_empty(), "{}", describe(&report));
    }

    /// The property: the baseline and `HEAD` merge with no violation but the
    /// known gaps of that baseline.
    #[test]
    #[ignore = "needs SUNRISE_BASELINE_DRIVER; the Cross-version merge CI job runs it"]
    fn baseline_and_head_merge_without_loss_or_break(steps in scenario()) {
        let report = execute(&baseline_mode(), &steps);
        prop_assert!(report.unexplained().is_empty(), "{}", describe(&report));
    }
}

/// Fixed scenarios that must run clean between any two builds of the matrix,
/// each named by what an older build got wrong.
fn regressions() -> Vec<(&'static str, Vec<Step>)> {
    let opened = |tail: Vec<Step>| {
        let mut steps = vec![
            Step::Create {
                on: Side::A,
                title: 0,
                priority: None,
            },
            Step::Settle,
        ];
        steps.extend(tail);
        steps
    };
    let future = |write, first| Step::Future {
        task: 0,
        write,
        first,
    };
    vec![
        // Two writers set different fields of one task with neither having
        // seen the other. The newer writer is one of them because the harness
        // holds its op back from A until the settle, which makes the writes
        // concurrent by construction rather than by a race with the relay.
        (
            "#319: a concurrent write to another field is kept",
            opened(vec![
                future(FutureWrite::Field, Side::B),
                Step::SetTitle {
                    on: Side::A,
                    task: 0,
                    title: 9,
                },
                Step::Settle,
            ]),
        ),
        // The two builds' own commands, back to back, both ways round.
        (
            "#1464: the two builds edit different fields of one task",
            opened(
                (0..4)
                    .flat_map(|n| {
                        let (title_on, priority_on) = if n % 2 == 0 {
                            (Side::A, Side::B)
                        } else {
                            (Side::B, Side::A)
                        };
                        [
                            Step::SetTitle {
                                on: title_on,
                                task: 0,
                                title: n,
                            },
                            Step::SetPriority {
                                on: priority_on,
                                task: 0,
                                priority: Some(n + 1),
                            },
                            Step::Settle,
                        ]
                    })
                    .collect(),
            ),
        ),
        (
            "#320: an unknown op kind is parked",
            opened(vec![future(FutureWrite::OpKind, Side::A)]),
        ),
        (
            "#321: an unknown enum value is kept",
            opened(vec![future(FutureWrite::EnumValue, Side::A)]),
        ),
        (
            "#322: an unknown nested kind is kept",
            opened(vec![future(FutureWrite::NestedKind, Side::A)]),
        ),
        (
            "#1473: a later edit does not erase `never_stale`",
            opened(vec![
                future(FutureWrite::NeverStale, Side::B),
                Step::Settle,
                Step::SetPriority {
                    on: Side::A,
                    task: 0,
                    priority: Some(2),
                },
                Step::Settle,
            ]),
        ),
        (
            "#324: a later edit does not erase a newer value",
            opened(vec![
                future(FutureWrite::EnumValue, Side::B),
                Step::Settle,
                Step::SetPriority {
                    on: Side::A,
                    task: 0,
                    priority: Some(2),
                },
                Step::Settle,
            ]),
        ),
    ]
}

fn assert_regressions_run_clean(mode: &Mode) {
    for (what, steps) in regressions() {
        let report = execute(mode, &steps);
        assert!(
            report.violations.is_empty(),
            "{what}:\n{}",
            describe(&report)
        );
    }
}

/// Run the snapshot leg both ways: each build compacts and publishes once, and
/// the other catches up from its record.
fn assert_snapshots_cross(mode: &Mode) {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert!(install_event_capture(), "another subscriber owns the log");
    for compactor in [Side::A, Side::B] {
        let baseline = runtime().block_on(snapshot_crossing(mode, compactor));
        assert_eq!(baseline.is_some(), matches!(mode, Mode::Baseline(_)));
    }
}

/// Run the snooze leg: a preference the baseline does not know outlives its
/// writes, its compaction and its upgrade.
fn assert_a_snooze_crosses(mode: &Mode) {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert!(install_event_capture(), "another subscriber owns the log");
    let baseline = runtime().block_on(snooze_crossing(mode));
    assert_eq!(baseline.is_some(), matches!(mode, Mode::Baseline(_)));
}

/// Run the leg in which a pin that lacks evicted ops is repaired.
fn assert_an_incomplete_pin_is_repaired(mode: &Mode) {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert!(install_event_capture(), "another subscriber owns the log");
    let baseline = runtime().block_on(incomplete_pin_crossing(mode));
    assert_eq!(baseline.is_some(), matches!(mode, Mode::Baseline(_)));
}

fn assert_gaps_reproduce(mode: &Mode, baseline: Option<&str>) {
    for gap in expected_gaps(baseline) {
        let report = execute(mode, &(gap.reproduction)());
        assert!(
            report.issues().contains(&gap.issue),
            "known gap #{} ({}) no longer reproduces. If its fix has reached this \
             run, remove its entry from KNOWN_GAPS.\n{}",
            gap.issue,
            gap.summary,
            describe(&report)
        );
        assert!(
            report.unexplained().is_empty(),
            "the reproduction of #{} broke the invariant in a way no known gap \
             explains:\n{}",
            gap.issue,
            describe(&report)
        );
    }
}

/// `HEAD` has no gap of its own: every regression, and every reproduction of a
/// baseline's gap, runs clean between two `HEAD` devices.
#[test]
fn every_fixed_scenario_runs_clean_between_head_devices() {
    assert!(expected_gaps(None).is_empty(), "HEAD expects no gap");
    assert_regressions_run_clean(&Mode::HeadOnly);
    for gap in sunrise_e2e::cross_version::gaps::KNOWN_GAPS {
        let report = execute(&Mode::HeadOnly, &(gap.reproduction)());
        assert!(
            report.violations.is_empty(),
            "the reproduction of #{} broke the invariant between HEAD devices:\n{}",
            gap.issue,
            describe(&report)
        );
    }
}

/// Withdraw a revocation of a paired device of the build `mode` names.
fn assert_a_reinstated_device_reads(mode: &Mode, planted: Planted) {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert!(install_event_capture(), "another subscriber owns the log");
    let baseline = runtime().block_on(reinstatement_crossing(mode, planted));
    assert_eq!(baseline.is_some(), matches!(mode, Mode::Baseline(_)));
}

/// A paired device whose revocation is withdrawn reads, over a relay, what was
/// written while it was out and since (#1550).
#[test]
fn a_reinstated_head_device_reads_what_it_missed() {
    assert_a_reinstated_device_reads(&Mode::HeadOnly, Planted::No);
}

/// The same of a baseline device: it opens the keys `HEAD` seals to it, and
/// the older epoch they come under, as ordinary ones.
#[test]
#[ignore = "needs SUNRISE_BASELINE_DRIVER; the Cross-version merge CI job runs it"]
fn a_reinstated_baseline_device_reads_what_it_missed() {
    assert_a_reinstated_device_reads(&baseline_mode(), Planted::No);
}

/// The keys a device revoked for good plants with the withdrawing one.
const PLANTED: [Planted; 2] = [Planted::BesideTheLiveKey, Planted::AboveTheLiveKey];

/// A reinstated device writes nothing under a key a device revoked for good
/// planted with the one that took it back (ADR-0041 §Decision 4).
#[test]
fn a_reinstated_head_device_writes_under_no_planted_key() {
    for planted in PLANTED {
        assert_a_reinstated_device_reads(&Mode::HeadOnly, planted);
    }
}

/// Nor does a baseline device, whose build credits every key to its sender and
/// ignores the holders the envelope names.
#[test]
#[ignore = "needs SUNRISE_BASELINE_DRIVER; the Cross-version merge CI job runs it"]
fn a_reinstated_baseline_device_writes_under_no_planted_key() {
    for planted in PLANTED {
        assert_a_reinstated_device_reads(&baseline_mode(), planted);
    }
}

/// The control of the snapshot leg.
#[test]
fn a_snapshot_and_a_compaction_cross_head_devices() {
    assert_snapshots_cross(&Mode::HeadOnly);
}

/// The control of the snooze leg.
#[test]
fn a_snoozed_notification_crosses_head_devices() {
    assert_a_snooze_crosses(&Mode::HeadOnly);
}

/// The control of the repair leg.
#[test]
fn an_incomplete_pin_is_repaired_between_head_devices() {
    assert_an_incomplete_pin_is_repaired(&Mode::HeadOnly);
}

/// #1538: a `core-v0.2.0` compactor whose own record replaced the complete one
/// catches up, once a device of this build has put back what that one lacks.
#[test]
#[ignore = "needs SUNRISE_BASELINE_DRIVER; the Cross-version merge CI job runs it"]
fn a_pin_the_baseline_left_incomplete_is_repaired() {
    assert_an_incomplete_pin_is_repaired(&baseline_mode());
}

/// Every regression runs clean between the baseline and `HEAD`: the vault
/// requires `core.field_ops` on both sides, so concurrent edits to different
/// fields both survive.
#[test]
#[ignore = "needs SUNRISE_BASELINE_DRIVER; the Cross-version merge CI job runs it"]
fn baseline_regressions_run_clean() {
    assert_regressions_run_clean(&baseline_mode());
}

/// A stream snapshot and a compaction cross the two builds, both ways.
#[test]
#[ignore = "needs SUNRISE_BASELINE_DRIVER; the Cross-version merge CI job runs it"]
fn a_snapshot_and_a_compaction_cross_the_two_builds() {
    assert_snapshots_cross(&baseline_mode());
}

/// A snoozed notification crosses a build that has no snoozes (ADR-0085 §3).
#[test]
#[ignore = "needs SUNRISE_BASELINE_DRIVER; the Cross-version merge CI job runs it"]
fn a_snoozed_notification_crosses_the_two_builds() {
    assert_a_snooze_crosses(&baseline_mode());
}

/// A rename issued right after a newer op, on the side still owed it, wins on
/// both sides (#1327). The newer op is a whole `Task` carrying the old title,
/// stamped past the wall clock, so a rename B stamps before the clock passes
/// the op's stamp loses to it, and the outcome turns on timing no seed fixes.
///
/// A one-millisecond lead leaves the rename inside the stamp only when the
/// delivery to A before it is quick, so the run stamps the op a second ahead:
/// the rename lands inside the stamp every time, and only the harness's wait
/// for the clock to pass it makes the rename win.
#[test]
fn a_rename_right_after_a_newer_op_wins_on_both_sides() {
    let steps = [
        Step::Create {
            on: Side::A,
            title: 0,
            priority: None,
        },
        Step::Settle,
        Step::Future {
            task: 0,
            write: FutureWrite::NestedKind,
            first: Side::A,
        },
        Step::SetTitle {
            on: Side::B,
            task: 0,
            title: 131,
        },
    ];
    let report = execute_with_stamp_lead(&Mode::HeadOnly, &steps, 1_000);
    assert!(report.violations.is_empty(), "{}", describe(&report));
}

/// Every gap expected of the baseline still happens against it.
#[test]
#[ignore = "needs SUNRISE_BASELINE_DRIVER; the Cross-version merge CI job runs it"]
fn baseline_known_gaps_still_reproduce() {
    let mode = baseline_mode();
    // Ask the driver which commit it is, through a run that does nothing.
    let probe = execute(&mode, &[]);
    let baseline = probe
        .baseline
        .clone()
        .expect("a baseline run reports its commit");
    assert!(
        probe.unexplained().is_empty(),
        "an empty scenario broke the invariant:\n{}",
        describe(&probe)
    );
    assert_gaps_reproduce(&mode, Some(&baseline));
}
