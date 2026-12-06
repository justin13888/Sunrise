//! Ported from the Apple app's `PlaceMonitorTests.swift`: the rules the
//! region manager follows, without a location service or a vault.

use super::*;

const ALL: [LocationAccess; 5] = [
    LocationAccess::NotDetermined,
    LocationAccess::Denied,
    LocationAccess::Restricted,
    LocationAccess::WhenInUse,
    LocationAccess::Always,
];

fn region(id: &str, at: i32) -> MonitoredRegion {
    MonitoredRegion {
        identifier: id.into(),
        lat_e7: at,
        lon_e7: at,
        radius_m: 150,
    }
}

#[test]
fn only_a_grant_allows_monitoring_and_only_a_refusal_is_refused() {
    let allows: Vec<_> = ALL.into_iter().filter(|a| a.allows_monitoring()).collect();
    let refused: Vec<_> = ALL.into_iter().filter(|a| a.is_refused()).collect();
    assert_eq!(allows, [LocationAccess::WhenInUse, LocationAccess::Always]);
    assert_eq!(
        refused,
        [LocationAccess::Denied, LocationAccess::Restricted]
    );
}

#[test]
fn the_state_is_off_until_the_opt_in_whatever_else_holds() {
    for access in ALL {
        for available in [true, false] {
            assert_eq!(
                monitoring_state(false, access, available, 3),
                MonitoringState::Off
            );
        }
    }
}

#[test]
fn a_refusal_reads_before_availability_and_availability_before_a_prompt() {
    use MonitoringState::{AwaitingPermission, Monitoring, Refused, Unavailable};
    assert_eq!(
        monitoring_state(true, LocationAccess::Denied, false, 0),
        Refused
    );
    assert_eq!(
        monitoring_state(true, LocationAccess::NotDetermined, false, 0),
        Unavailable
    );
    assert_eq!(
        monitoring_state(true, LocationAccess::NotDetermined, true, 0),
        AwaitingPermission
    );
    assert_eq!(
        monitoring_state(true, LocationAccess::WhenInUse, true, 1),
        Monitoring { count: 1 }
    );
}

#[test]
fn the_opt_in_asks_once_and_registers_unless_the_prompt_is_pending() {
    let step = |a| {
        let s = opt_in_step(a);
        (s.request_access, s.reconcile)
    };
    assert_eq!(
        step(LocationAccess::NotDetermined),
        (true, false),
        "nothing until the user answers"
    );
    assert_eq!(
        step(LocationAccess::WhenInUse),
        (true, true),
        "asks for Always and registers at once"
    );
    assert_eq!(step(LocationAccess::Always), (false, true));
    assert_eq!(
        step(LocationAccess::Denied),
        (false, true),
        "a refusal is not asked again"
    );
}

#[test]
fn an_access_change_clears_on_a_refusal_and_registers_on_a_grant() {
    use AccessChange::{ClearPresence, Nothing, Reconcile};
    let nd = Some(LocationAccess::NotDetermined);
    assert_eq!(access_change(nd, LocationAccess::Always, true), Reconcile);
    assert_eq!(
        access_change(nd, LocationAccess::Denied, true),
        ClearPresence
    );
    assert_eq!(
        access_change(nd, LocationAccess::Always, false),
        Nothing,
        "no opt-in"
    );
    assert_eq!(
        access_change(Some(LocationAccess::Always), LocationAccess::Always, true),
        Nothing,
        "no change"
    );
    assert_eq!(
        access_change(
            Some(LocationAccess::Always),
            LocationAccess::NotDetermined,
            true
        ),
        Nothing
    );
}

/// At launch there is no earlier reading: a grant rebuilds presence, a
/// refusal clears it, and a pending prompt waits.
#[test]
fn a_launch_rebuilds_or_clears_presence() {
    assert_eq!(
        access_change(None, LocationAccess::Always, true),
        AccessChange::Reconcile
    );
    assert_eq!(
        access_change(None, LocationAccess::Restricted, true),
        AccessChange::ClearPresence
    );
    assert_eq!(
        access_change(None, LocationAccess::NotDetermined, true),
        AccessChange::Nothing
    );
    assert_eq!(
        access_change(None, LocationAccess::Always, false),
        AccessChange::Nothing
    );
}

#[test]
fn crossings_reach_presence_only_for_a_place_and_only_once_opted_in() {
    let gym = "plc_01HZX4T7Q0000000000000000Z";
    let entered = RegionEvent::Entered {
        identifier: gym.into(),
    };
    assert_eq!(
        region_action(&entered, true),
        RegionAction::Arrive { place: gym.into() }
    );
    assert_eq!(region_action(&entered, false), RegionAction::Ignore);
    assert_eq!(
        region_action(
            &RegionEvent::Exited {
                identifier: gym.into()
            },
            true
        ),
        RegionAction::Report {
            place: gym.into(),
            present: false
        }
    );
    assert_eq!(
        region_action(
            &RegionEvent::State {
                identifier: gym.into(),
                inside: Some(true)
            },
            true
        ),
        RegionAction::Report {
            place: gym.into(),
            present: true
        }
    );
    for unknown in [
        RegionEvent::State {
            identifier: gym.into(),
            inside: None,
        },
        RegionEvent::Failed {
            identifier: gym.into(),
        },
    ] {
        assert_eq!(
            region_action(&unknown, true),
            RegionAction::Forget { place: gym.into() }
        );
    }
}

#[test]
fn the_trigger_reselects_and_a_foreign_region_does_nothing() {
    let exit_trigger = RegionEvent::Exited {
        identifier: RESELECT_IDENTIFIER.into(),
    };
    assert_eq!(region_action(&exit_trigger, true), RegionAction::Reselect);
    assert_eq!(region_action(&exit_trigger, false), RegionAction::Ignore);
    for event in [
        RegionEvent::Entered {
            identifier: RESELECT_IDENTIFIER.into(),
        },
        RegionEvent::Entered {
            identifier: "someone.else".into(),
        },
        RegionEvent::Exited {
            identifier: "someone.else".into(),
        },
        RegionEvent::State {
            identifier: RESELECT_IDENTIFIER.into(),
            inside: Some(true),
        },
        RegionEvent::Failed {
            identifier: "someone.else".into(),
        },
        RegionEvent::Access {
            access: LocationAccess::Always,
        },
    ] {
        assert_eq!(
            region_action(&event, true),
            RegionAction::Ignore,
            "{event:?}"
        );
    }
}

/// The pure rule: unchanged regions stay, a moved one is registered again,
/// the trigger follows the position, and nothing foreign moves.
#[test]
fn the_plan_touches_only_what_changed() {
    let kept = region("plc_A", 1);
    let moved = region("plc_B", 2);
    let moved_now = region("plc_B", 3);
    let gone = region("plc_C", 4);
    let foreign = region("other", 5);

    let plan = plan_regions(
        &["plc_A".into(), "plc_B".into()],
        &[kept.clone(), moved_now.clone()],
        Some((9, 9)),
        &[kept.clone(), moved, gone, foreign],
    );

    assert_eq!(plan.wanted, vec![kept, moved_now]);
    assert_eq!(plan.stop, ["plc_B", "plc_C"]);
    assert_eq!(plan.forget, ["plc_B", "plc_C"]);
    let started: Vec<_> = plan.start.iter().map(|r| r.identifier.as_str()).collect();
    assert_eq!(started, ["plc_B", RESELECT_IDENTIFIER]);
    let trigger = plan.start.last().unwrap();
    assert_eq!(
        (trigger.lat_e7, trigger.lon_e7, trigger.radius_m),
        (9, 9, RESELECT_RADIUS_M)
    );
}

/// A selected id the catalogue lacks is skipped, the first catalogue entry
/// for an id counts, and a trigger with no position to follow is dropped
/// without forgetting any presence.
#[test]
fn the_plan_skips_unknown_ids_and_drops_a_stale_trigger() {
    let trigger = MonitoredRegion {
        identifier: RESELECT_IDENTIFIER.into(),
        lat_e7: 0,
        lon_e7: 0,
        radius_m: RESELECT_RADIUS_M,
    };
    let plan = plan_regions(
        &["plc_gone".into(), "plc_A".into()],
        &[region("plc_A", 1), region("plc_A", 7)],
        None,
        &[trigger],
    );
    assert_eq!(plan.wanted, vec![region("plc_A", 1)]);
    assert_eq!(plan.start, vec![region("plc_A", 1)]);
    assert_eq!(plan.stop, [RESELECT_IDENTIFIER]);
    assert!(plan.forget.is_empty());
}

#[test]
fn an_opt_out_drops_ours_and_leaves_anyone_elses() {
    let held = [
        region("plc_A", 1),
        region("someone.else", 2),
        region(RESELECT_IDENTIFIER, 3),
    ];
    assert_eq!(ours(&held), ["plc_A", RESELECT_IDENTIFIER]);
    assert!(is_ours("plc_x") && is_ours(RESELECT_IDENTIFIER) && !is_ours("x"));
    assert!(is_place("plc_x") && !is_place(RESELECT_IDENTIFIER));
}
