//! The region manager's decisions (ADR-0051 §3 and §5,
//! `docs/02-domain/places.md` §Region selection): what monitoring says, what
//! the opt-in asks for, what each OS event does to presence, and which
//! regions to register and drop.
//!
//! The client keeps only the OS calls: registering a region, asking for
//! permission, reading a fix. Which places to watch is the core's
//! `select_regions`; this module turns that selection into the OS's regions,
//! with one slot left for the re-selection trigger, a region around the
//! position the selection was made from whose exit re-runs it, so the nearest
//! set follows the user.
//!
//! Ported from the Apple app's `PlaceMonitor.swift` and `RegionMonitor.swift`,
//! with their tests.

use std::collections::BTreeSet;

/// iOS monitors at most 20 regions per app, and macOS has a similar limit.
pub const REGION_CAP: u32 = 20;

/// The re-selection trigger's identifier. Not a `plc_` id, so it is never
/// mistaken for a place.
pub const RESELECT_IDENTIFIER: &str = "sunrise.places.reselect";

/// How far the user moves, in metres, before the selection runs again.
pub const RESELECT_RADIUS_M: u32 = 2000;

/// What the user has let the app do with location, as region monitoring
/// reads it: the OS's own status, mapped once by the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LocationAccess {
    /// Never asked.
    NotDetermined,
    /// Refused, or turned off for the whole device.
    Denied,
    /// Not the user's to grant: parental controls or a profile.
    Restricted,
    /// While the app is in use.
    WhenInUse,
    /// Always, which background region events need on iOS.
    Always,
}

impl LocationAccess {
    /// Whether regions can be registered at all.
    #[must_use]
    pub const fn allows_monitoring(self) -> bool {
        matches!(self, Self::WhenInUse | Self::Always)
    }

    /// Whether the answer is a refusal the app cannot ask again for: the
    /// supported state ADR-0051 §3 describes, where every place reads as
    /// unknown.
    #[must_use]
    pub const fn is_refused(self) -> bool {
        matches!(self, Self::Denied | Self::Restricted)
    }
}

/// Where this device stands with place monitoring, as the views say it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MonitoringState {
    /// The user has not asked for it. Nothing is registered.
    Off,
    /// The user asked; the system prompt is up or has not been answered.
    AwaitingPermission,
    /// The user asked and location was refused, or is not theirs to grant.
    /// Every place requirement reads as unknown.
    Refused,
    /// This device cannot monitor regions.
    Unavailable,
    /// Monitoring this many places.
    Monitoring {
        /// How many places are registered.
        count: u32,
    },
}

/// What monitoring says now: off until the opt-in, then a refusal before
/// availability, and availability before a pending prompt. Only
/// [`MonitoringState::Monitoring`] may register a region.
#[must_use]
pub const fn monitoring_state(
    opted_in: bool,
    access: LocationAccess,
    available: bool,
    count: u32,
) -> MonitoringState {
    if !opted_in {
        MonitoringState::Off
    } else if access.is_refused() {
        MonitoringState::Refused
    } else if !available {
        MonitoringState::Unavailable
    } else if !access.allows_monitoring() {
        MonitoringState::AwaitingPermission
    } else {
        MonitoringState::Monitoring { count }
    }
}

/// What "Remind me when I'm here" does, from the access it finds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct OptInStep {
    /// Ask the OS for permission (Always).
    pub request_access: bool,
    /// Register the selected regions now.
    pub reconcile: bool,
}

/// The opt-in, the one route to a permission prompt. Never asked: ask, and
/// wait for the answer. When-in-use, granted earlier through "use my current
/// location": ask for Always too, since on iOS a region enter reaches a
/// suspended app only with it, and register at once all the same, because
/// when-in-use already reports while the app is open. A refusal is the
/// system's to repeat, so it only records the choice.
#[must_use]
pub const fn opt_in_step(access: LocationAccess) -> OptInStep {
    match access {
        LocationAccess::NotDetermined => OptInStep {
            request_access: true,
            reconcile: false,
        },
        LocationAccess::WhenInUse => OptInStep {
            request_access: true,
            reconcile: true,
        },
        LocationAccess::Denied | LocationAccess::Restricted | LocationAccess::Always => OptInStep {
            request_access: false,
            reconcile: true,
        },
    }
}

/// What a change of access does to presence and the regions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccessChange {
    /// Nothing.
    Nothing,
    /// A refusal: every place is unknown and nothing stays registered.
    ClearPresence,
    /// Access that allows monitoring: register the selection.
    Reconcile,
}

/// What access moving from `before` to `now` does, for a user who has (or
/// has not) opted in. `before` is `None` when there is no earlier reading: a
/// launch picking up where an earlier one left off, which rebuilds presence
/// from the OS's answers or clears it on a refusal. Without the opt-in, or
/// with no change, nothing; nor while the prompt is unanswered.
#[must_use]
pub fn access_change(
    before: Option<LocationAccess>,
    now: LocationAccess,
    opted_in: bool,
) -> AccessChange {
    if !opted_in || before == Some(now) {
        AccessChange::Nothing
    } else if now.is_refused() {
        AccessChange::ClearPresence
    } else if now.allows_monitoring() {
        AccessChange::Reconcile
    } else {
        AccessChange::Nothing
    }
}

/// What the OS reported.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RegionEvent {
    /// The authorization changed, or was read for the first time.
    Access {
        /// The access now.
        access: LocationAccess,
    },
    /// The answer to a state request: inside, outside, or `None` for "cannot
    /// say".
    State {
        /// The region.
        identifier: String,
        /// Inside it, outside it, or unknown.
        inside: Option<bool>,
    },
    /// The user crossed into a region.
    Entered {
        /// The region.
        identifier: String,
    },
    /// The user crossed out of one.
    Exited {
        /// The region.
        identifier: String,
    },
    /// The OS could not monitor this region.
    Failed {
        /// The region.
        identifier: String,
    },
}

/// What one region event does.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RegionAction {
    /// Nothing: no opt-in, or a region that is not a place.
    Ignore,
    /// Tell the core the user is (or is not) at `place`.
    Report {
        /// The `plc_` id.
        place: String,
        /// Inside its region.
        present: bool,
    },
    /// The OS cannot say: `place` reads as unknown again.
    Forget {
        /// The `plc_` id.
        place: String,
    },
    /// The user arrived at `place`: report it present, then hand the open
    /// tasks requiring it to `place_arrival`.
    Arrive {
        /// The `plc_` id.
        place: String,
    },
    /// The user left the trigger region: select again around where they are.
    Reselect,
}

/// What `event` does for a user who has (or has not) opted in. An event
/// before the opt-in, or after the opt-out, does nothing: nothing reaches the
/// core's presence unless the user asked for it. Only a place's region
/// reaches presence: the trigger, or a region this app did not register, is
/// not a place. [`RegionEvent::Access`] is [`access_change`]'s, and reads
/// [`RegionAction::Ignore`] here.
#[must_use]
pub fn region_action(event: &RegionEvent, opted_in: bool) -> RegionAction {
    let place = |id: &str| is_place(id).then(|| id.to_owned());
    if !opted_in {
        return RegionAction::Ignore;
    }
    let action = match event {
        RegionEvent::Access { .. } => None,
        RegionEvent::State {
            identifier,
            inside: Some(present),
        } => place(identifier).map(|place| RegionAction::Report {
            place,
            present: *present,
        }),
        RegionEvent::State {
            identifier,
            inside: None,
        }
        | RegionEvent::Failed { identifier } => {
            place(identifier).map(|place| RegionAction::Forget { place })
        }
        RegionEvent::Entered { identifier } => {
            place(identifier).map(|place| RegionAction::Arrive { place })
        }
        RegionEvent::Exited { identifier } if identifier == RESELECT_IDENTIFIER => {
            Some(RegionAction::Reselect)
        }
        RegionEvent::Exited { identifier } => place(identifier).map(|place| RegionAction::Report {
            place,
            present: false,
        }),
    };
    action.unwrap_or(RegionAction::Ignore)
}

/// Whether `identifier` names a place's region.
#[must_use]
pub fn is_place(identifier: &str) -> bool {
    identifier.starts_with("plc_")
}

/// Whether this app registered `identifier`: a place, or the trigger.
#[must_use]
pub fn is_ours(identifier: &str) -> bool {
    is_place(identifier) || identifier == RESELECT_IDENTIFIER
}

/// One circular region, as it is handed to the OS.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MonitoredRegion {
    /// A `plc_` id, or [`RESELECT_IDENTIFIER`].
    pub identifier: String,
    /// Latitude × 10⁷, as the core stores it.
    pub lat_e7: i32,
    /// Longitude × 10⁷.
    pub lon_e7: i32,
    /// Radius in metres.
    pub radius_m: u32,
}

/// What to register and drop to make the OS's regions the selection.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RegionPlan {
    /// The selected places' regions, in the selection's order: ask the OS
    /// for each one's state, and count them as monitored.
    pub wanted: Vec<MonitoredRegion>,
    /// Register these.
    pub start: Vec<MonitoredRegion>,
    /// Drop these, by identifier, sorted.
    pub stop: Vec<String>,
    /// Of [`Self::stop`], the places whose presence reads as unknown again.
    pub forget: Vec<String>,
}

/// The plan from the core's `selected` place ids, the live places' regions
/// (`catalogue`, the first per id counts), the position the selection was
/// made from, and what the OS holds.
///
/// A region the OS holds with the same geometry is left alone; one that
/// moved is dropped and registered again, which the OS treats as a new
/// region, so its presence is forgotten until the state answer arrives; a
/// region that is not ours is never touched. A selected id the catalogue
/// lacks is skipped. The trigger goes around `near`, when there is one.
#[must_use]
pub fn plan_regions(
    selected: &[String],
    catalogue: &[MonitoredRegion],
    near: Option<(i32, i32)>,
    monitored: &[MonitoredRegion],
) -> RegionPlan {
    let wanted: Vec<MonitoredRegion> = selected
        .iter()
        .filter_map(|id| catalogue.iter().find(|r| r.identifier == *id).cloned())
        .collect();
    let mut target = wanted.clone();
    if let Some((lat_e7, lon_e7)) = near {
        target.push(MonitoredRegion {
            identifier: RESELECT_IDENTIFIER.to_owned(),
            lat_e7,
            lon_e7,
            radius_m: RESELECT_RADIUS_M,
        });
    }
    let held: Vec<&MonitoredRegion> = monitored
        .iter()
        .filter(|r| is_ours(&r.identifier))
        .collect();
    let start = target
        .iter()
        .filter(|r| !held.contains(r))
        .cloned()
        .collect();
    let stop: BTreeSet<String> = held
        .iter()
        .filter(|r| !target.contains(r))
        .map(|r| r.identifier.clone())
        .collect();
    let forget = stop.iter().filter(|id| is_place(id)).cloned().collect();
    RegionPlan {
        wanted,
        start,
        stop: stop.into_iter().collect(),
        forget,
    }
}

/// What an opt-out drops: every region the OS holds that this app
/// registered, and none of anyone else's.
#[must_use]
pub fn ours(monitored: &[MonitoredRegion]) -> Vec<String> {
    monitored
        .iter()
        .filter(|r| is_ours(&r.identifier))
        .map(|r| r.identifier.clone())
        .collect()
}

#[cfg(test)]
mod tests;
