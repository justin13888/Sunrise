//! A snoozed notification crossing a build that has none (ADR-0085 §3).

use sunrise_e2e::cross_version::events::install_event_capture;
use sunrise_e2e::cross_version::{snooze_crossing, Mode};

use super::{baseline_mode, runtime, SERIAL};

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

/// The control of the snooze leg.
#[test]
fn a_snoozed_notification_crosses_head_devices() {
    assert_a_snooze_crosses(&Mode::HeadOnly);
}

/// A snoozed notification crosses a build that has no snoozes (ADR-0085 §3).
#[test]
#[ignore = "needs SUNRISE_BASELINE_DRIVER; the Cross-version merge CI job runs it"]
fn a_snoozed_notification_crosses_the_two_builds() {
    assert_a_snooze_crosses(&baseline_mode());
}
