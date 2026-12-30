//! An op from inside a gap in a device's log, coming after a record went on past
//! the gap (ADR-0086 §9).

use sunrise_e2e::cross_version::events::install_event_capture;
use sunrise_e2e::cross_version::{late_op_crossing, Mode};

use super::{baseline_mode, runtime, SERIAL};

/// Run the leg in which an op from inside a passed gap comes late.
fn assert_a_late_op_is_had_after_an_update(mode: &Mode) {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert!(install_event_capture(), "another subscriber owns the log");
    let baseline = runtime().block_on(late_op_crossing(mode));
    assert_eq!(baseline.is_some(), matches!(mode, Mode::Baseline(_)));
}

/// The control of the leg with a late op.
#[test]
fn an_op_from_a_passed_gap_reaches_a_head_device() {
    assert_a_late_op_is_had_after_an_update(&Mode::HeadOnly);
}

/// `core-v0.2.0` drops an op from inside a gap once it has read a record that goes
/// past the gap. This build, opening that vault, gets the edit from the pin within two
/// days, once somebody writes in the Stream.
#[test]
#[ignore = "needs SUNRISE_BASELINE_DRIVER; the Cross-version merge CI job runs it"]
fn an_op_the_baseline_dropped_is_there_after_an_update() {
    assert_a_late_op_is_had_after_an_update(&baseline_mode());
}
