//! The region manager and "here now", lowered onto UniFFI:
//! [`sunrise_client_core::places::regions`] (monitoring state, the opt-in,
//! what each OS event does, the regions to register and drop) and
//! [`sunrise_client_core::places::here`] (task counts and `place_arrival`).
//!
//! The client keeps the OS calls: registering a region, asking for
//! permission, reading a fix, posting a notification. Nothing is decided
//! here.

use std::collections::HashMap;

use sunrise_client_core::places::here;
use sunrise_client_core::places::regions::{
    self, AccessChange, LocationAccess, MonitoredRegion, MonitoringState, RegionAction,
    RegionEvent, RegionPlan,
};
use sunrise_domain::InterruptionLevel;
use sunrise_id::EntityRef;

use crate::dto::TaskItem;
use crate::notifications::NotificationPolicyItem;
use crate::places::{ApproxPosition, PlaceItem, TaskPlaceStatusItem};

/// See [`sunrise_client_core::places::regions::LocationAccess`].
#[uniffi::remote(Enum)]
pub enum LocationAccess {
    NotDetermined,
    Denied,
    Restricted,
    WhenInUse,
    Always,
}

/// See [`sunrise_client_core::places::regions::RegionEvent`].
#[uniffi::remote(Enum)]
pub enum RegionEvent {
    Access {
        access: LocationAccess,
    },
    State {
        identifier: String,
        inside: Option<bool>,
    },
    Entered {
        identifier: String,
    },
    Exited {
        identifier: String,
    },
    Failed {
        identifier: String,
    },
}

/// See [`sunrise_client_core::places::regions::MonitoredRegion`].
#[uniffi::remote(Record)]
pub struct MonitoredRegion {
    pub identifier: String,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub radius_m: u32,
}

/// See [`sunrise_client_core::places::regions::RegionPlan`].
#[uniffi::remote(Record)]
pub struct RegionPlan {
    pub wanted: Vec<MonitoredRegion>,
    pub start: Vec<MonitoredRegion>,
    pub stop: Vec<String>,
    pub forget: Vec<String>,
}

/// See [`sunrise_client_core::places::regions::MonitoringState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum PlaceMonitoringState {
    /// Not asked for. Nothing is registered.
    Off,
    /// Asked for; the system prompt is up or unanswered.
    AwaitingPermission,
    /// Refused: every place requirement reads as unknown.
    Refused,
    /// This device cannot monitor regions.
    Unavailable,
    /// Monitoring `count` places.
    Monitoring {
        /// How many places are registered.
        count: u32,
    },
}

impl From<MonitoringState> for PlaceMonitoringState {
    fn from(s: MonitoringState) -> Self {
        match s {
            MonitoringState::Off => Self::Off,
            MonitoringState::AwaitingPermission => Self::AwaitingPermission,
            MonitoringState::Refused => Self::Refused,
            MonitoringState::Unavailable => Self::Unavailable,
            MonitoringState::Monitoring { count } => Self::Monitoring { count },
        }
    }
}

/// See [`sunrise_client_core::places::regions::OptInStep`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct PlaceOptInStep {
    /// Ask the OS for permission.
    pub request_access: bool,
    /// Register the selected regions now.
    pub reconcile: bool,
}

/// See [`sunrise_client_core::places::regions::AccessChange`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PlaceAccessChange {
    /// Nothing.
    Nothing,
    /// Every place is unknown; nothing stays registered.
    ClearPresence,
    /// Register the selection.
    Reconcile,
}

impl From<AccessChange> for PlaceAccessChange {
    fn from(c: AccessChange) -> Self {
        match c {
            AccessChange::Nothing => Self::Nothing,
            AccessChange::ClearPresence => Self::ClearPresence,
            AccessChange::Reconcile => Self::Reconcile,
        }
    }
}

/// See [`sunrise_client_core::places::regions::RegionAction`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PlaceRegionAction {
    /// Nothing.
    Ignore,
    /// Tell the core the user is (or is not) at `place`.
    Report {
        /// The `plc_` id.
        place: String,
        /// Inside its region.
        present: bool,
    },
    /// `place` reads as unknown again.
    Forget {
        /// The `plc_` id.
        place: String,
    },
    /// Report `place` present, then hand its tasks to `place_arrival`.
    Arrive {
        /// The `plc_` id.
        place: String,
    },
    /// Select again around where the user is.
    Reselect,
}

impl From<RegionAction> for PlaceRegionAction {
    fn from(a: RegionAction) -> Self {
        match a {
            RegionAction::Ignore => Self::Ignore,
            RegionAction::Report { place, present } => Self::Report { place, present },
            RegionAction::Forget { place } => Self::Forget { place },
            RegionAction::Arrive { place } => Self::Arrive { place },
            RegionAction::Reselect => Self::Reselect,
        }
    }
}

/// Whether `access` lets regions be registered.
#[uniffi::export]
#[must_use]
pub fn location_access_allows_monitoring(access: LocationAccess) -> bool {
    access.allows_monitoring()
}

/// Whether `access` is a refusal the app cannot ask again for.
#[uniffi::export]
#[must_use]
pub fn location_access_is_refused(access: LocationAccess) -> bool {
    access.is_refused()
}

/// What monitoring says now.
#[uniffi::export]
#[must_use]
pub fn place_monitoring_state(
    opted_in: bool,
    access: LocationAccess,
    available: bool,
    count: u32,
) -> PlaceMonitoringState {
    regions::monitoring_state(opted_in, access, available, count).into()
}

/// What the opt-in does from `access`.
#[uniffi::export]
#[must_use]
pub fn place_opt_in_step(access: LocationAccess) -> PlaceOptInStep {
    let step = regions::opt_in_step(access);
    PlaceOptInStep {
        request_access: step.request_access,
        reconcile: step.reconcile,
    }
}

/// What access moving from `before` (absent at launch) to `now` does.
#[uniffi::export]
#[must_use]
pub fn place_access_change(
    before: Option<LocationAccess>,
    now: LocationAccess,
    opted_in: bool,
) -> PlaceAccessChange {
    regions::access_change(before, now, opted_in).into()
}

/// What one region event does.
#[uniffi::export]
#[must_use]
pub fn place_region_action(event: RegionEvent, opted_in: bool) -> PlaceRegionAction {
    regions::region_action(&event, opted_in).into()
}

/// The regions to register and drop, from the core's `selected` place ids,
/// the live `places`, the position the selection was made from, and what the
/// OS holds.
#[uniffi::export]
#[must_use]
pub fn place_region_plan(
    selected: Vec<String>,
    places: Vec<PlaceItem>,
    near: Option<ApproxPosition>,
    monitored: Vec<MonitoredRegion>,
) -> RegionPlan {
    let catalogue: Vec<MonitoredRegion> = places
        .into_iter()
        .map(|p| MonitoredRegion {
            identifier: p.id.to_str(),
            lat_e7: p.lat_e7,
            lon_e7: p.lon_e7,
            radius_m: p.radius_m,
        })
        .collect();
    regions::plan_regions(
        &selected,
        &catalogue,
        near.map(|n| (n.lat_e7, n.lon_e7)),
        &monitored,
    )
}

/// The regions an opt-out drops: this app's, and no one else's.
#[uniffi::export]
#[must_use]
pub fn place_regions_ours(monitored: Vec<MonitoredRegion>) -> Vec<String> {
    regions::ours(&monitored)
}

/// The OS's cap on monitored regions.
#[uniffi::export]
#[must_use]
pub const fn place_region_cap() -> u32 {
    regions::REGION_CAP
}

/// The re-selection trigger's region identifier.
#[uniffi::export]
#[must_use]
pub fn place_reselect_identifier() -> String {
    regions::RESELECT_IDENTIFIER.to_owned()
}

/// How many open tasks name each place, by `plc_` id.
#[uniffi::export]
#[must_use]
pub fn place_task_counts(requirements: Vec<TaskPlaceStatusItem>) -> HashMap<String, u32> {
    here::task_counts(requirements.iter().map(|r| &r.places))
        .into_iter()
        .collect()
}

/// One region enter: the place's name, never its id, and the open tasks
/// requiring it that "here now" lists.
#[derive(Debug, Clone, uniffi::Record)]
pub struct PlaceArrival {
    /// The place's display name.
    pub place_name: String,
    /// The tasks, in "here now"'s order.
    pub tasks: Vec<TaskItem>,
}

/// What arriving at `place` is about, from the core's answers now; absent
/// when there is nothing to say.
#[uniffi::export]
#[must_use]
pub fn place_arrival(
    place: String,
    requirements: Vec<TaskPlaceStatusItem>,
    places: Vec<PlaceItem>,
    here_now: Vec<TaskItem>,
) -> Option<PlaceArrival> {
    let ids: Vec<EntityRef> = here_now.iter().map(|t| t.id).collect();
    let place_ids: Vec<String> = places.iter().map(|p| p.id.to_str()).collect();
    let picked = here::arrival(
        &place,
        requirements.iter().map(|r| (&r.task, r.places.as_slice())),
        place_ids
            .iter()
            .zip(&places)
            .map(|(id, p)| (id.as_str(), p.name.as_str())),
        &ids,
    )?;
    let place_name = picked.place_name.to_owned();
    let tasks = picked
        .tasks
        .iter()
        .filter_map(|&i| here_now.get(i).cloned())
        .collect();
    Some(PlaceArrival { place_name, tasks })
}

/// What the `place_arrival` notification says; the client words it. See
/// [`sunrise_client_core::places::here::ArrivalNotice`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PlaceArrivalNotice {
    /// The one identifier every arrival is posted under.
    pub identifier: String,
    /// The place's name, for the title.
    pub place_name: String,
    /// The one task's title, the body; absent with more than one.
    pub single_title: Option<String>,
    /// How many tasks it is about.
    pub task_count: u32,
    /// The task Mark Done acts on; absent with more than one.
    pub entity: Option<EntityRef>,
    /// How loud.
    pub level: InterruptionLevel,
}

/// The notice for `arrival`.
#[uniffi::export]
#[must_use]
pub fn place_arrival_notice(arrival: PlaceArrival) -> PlaceArrivalNotice {
    let tasks: Vec<(EntityRef, &str)> = arrival
        .tasks
        .iter()
        .map(|t| (t.id, t.title.as_str()))
        .collect();
    let notice = here::arrival_notice(&tasks);
    PlaceArrivalNotice {
        identifier: notice.identifier,
        place_name: arrival.place_name,
        single_title: notice.single_title,
        task_count: notice.task_count,
        entity: notice.entity,
        level: notice.level,
    }
}

/// The identifier every arrival is posted under.
#[uniffi::export]
#[must_use]
pub fn place_arrival_identifier() -> String {
    here::arrival_identifier()
}

/// Whether an arrival about `task_count` tasks may be posted, under the
/// catalog `policy` the last reconcile read (absent before the first).
#[uniffi::export]
#[must_use]
pub fn place_arrival_may_post(
    allows_scheduling: bool,
    notifications_on: bool,
    policy: Option<NotificationPolicyItem>,
    task_count: u32,
) -> bool {
    let toggles = policy.map(|p| p.toggles).unwrap_or_default();
    here::arrival_may_post(
        allows_scheduling,
        notifications_on,
        toggles.into_iter().map(|t| (t.kind, t.enabled)),
        usize::try_from(task_count).unwrap_or(usize::MAX),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_id::EntityKind;

    fn place(n: u8, name: &str) -> PlaceItem {
        PlaceItem {
            id: EntityRef::new(EntityKind::Place, [n; 16]),
            created_at: jiff::Timestamp::UNIX_EPOCH,
            updated_at: jiff::Timestamp::UNIX_EPOCH,
            name: name.into(),
            lat_e7: i32::from(n),
            lon_e7: i32::from(n),
            radius_m: 150,
            address_label: None,
            deleted: false,
        }
    }

    #[test]
    fn the_plan_reads_the_catalogue_as_regions_and_adds_the_trigger() {
        let gym = place(1, "Gym");
        let plan = place_region_plan(
            vec![gym.id.to_str()],
            vec![gym.clone(), place(2, "Office")],
            Some(ApproxPosition {
                lat_e7: 9,
                lon_e7: 9,
            }),
            vec![],
        );
        assert_eq!(
            plan.wanted,
            vec![MonitoredRegion {
                identifier: gym.id.to_str(),
                lat_e7: 1,
                lon_e7: 1,
                radius_m: 150
            }]
        );
        assert_eq!(plan.start.len(), 2);
        assert_eq!(plan.start[1].identifier, place_reselect_identifier());
    }

    #[test]
    fn the_state_and_actions_cross_as_themselves() {
        assert_eq!(
            place_monitoring_state(true, LocationAccess::Always, true, 2),
            PlaceMonitoringState::Monitoring { count: 2 }
        );
        assert_eq!(
            place_access_change(None, LocationAccess::Denied, true),
            PlaceAccessChange::ClearPresence
        );
        let gym = place(1, "Gym").id.to_str();
        assert_eq!(
            place_region_action(
                RegionEvent::Entered {
                    identifier: gym.clone()
                },
                true
            ),
            PlaceRegionAction::Arrive { place: gym }
        );
        assert!(place_opt_in_step(LocationAccess::NotDetermined).request_access);
        assert_eq!(place_region_cap(), 20);
    }

    #[test]
    fn an_arrival_without_a_policy_posts_nothing() {
        assert!(!place_arrival_may_post(true, true, None, 1));
        assert_eq!(place_arrival_identifier(), "sunrise.alert.place_arrival");
    }
}
