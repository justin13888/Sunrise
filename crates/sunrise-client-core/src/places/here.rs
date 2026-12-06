//! "Here now" and `place_arrival` (`docs/02-domain/places.md` §Views and
//! notifications, `docs/08-features/notifications.md` row 18): how many open
//! tasks name each place, which tasks an arrival is about, and what its
//! notification says and when it may be posted.
//!
//! Nothing here keeps presence. The inputs are the core's answers, read now:
//! `place_requirements`, the live places and `here_now`.
//!
//! Ported from the Apple app's `HereNowModel.swift`, the arrival half of
//! `PlaceMonitor.swift` and `PlaceArrivalNotification.swift`, with their
//! tests.

use std::collections::{BTreeMap, BTreeSet};

use sunrise_domain::{InterruptionLevel, NotificationKind};
use sunrise_id::EntityRef;

use crate::reminders::ALERT_PREFIX;

/// How many open tasks name each place: one per task, however many of its
/// constraints name the place. `requirements` is each open task's places.
#[must_use]
pub fn task_counts<'a, P>(requirements: impl IntoIterator<Item = P>) -> BTreeMap<String, u32>
where
    P: IntoIterator<Item = &'a String>,
{
    let mut counts = BTreeMap::new();
    for places in requirements {
        let distinct: BTreeSet<&String> = places.into_iter().collect();
        for place in distinct {
            *counts.entry(place.clone()).or_insert(0u32) += 1;
        }
    }
    counts
}

/// One region enter: the place's name, and which of "here now"'s tasks it is
/// about. It carries the name and never the id, so nothing posted pairs a
/// place id with a presence (ADR-0051 §3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arrival<'a> {
    /// The place's display name.
    pub place_name: &'a str,
    /// Indices into `here_now` of the open tasks requiring the place, in its
    /// order.
    pub tasks: Vec<usize>,
}

/// What arriving at `place` is about: the open tasks that require it
/// (`requirements`, each task with its places) and that "here now" lists, in
/// `here_now`'s order. `None` when no task requires it, the live catalogue
/// (ids and names, the first per id counts) has no such place, or none of
/// those tasks is listed: there is nothing to say.
#[must_use]
pub fn arrival<'a, 'r>(
    place: &str,
    requirements: impl IntoIterator<Item = (&'r EntityRef, &'r [String])>,
    catalogue: impl IntoIterator<Item = (&'a str, &'a str)>,
    here_now: &[EntityRef],
) -> Option<Arrival<'a>> {
    let requiring: BTreeSet<&EntityRef> = requirements
        .into_iter()
        .filter(|(_, places)| places.iter().any(|p| p == place))
        .map(|(task, _)| task)
        .collect();
    if requiring.is_empty() {
        return None;
    }
    let place_name = catalogue
        .into_iter()
        .find(|(id, _)| *id == place)
        .map(|(_, name)| name)?;
    let tasks: Vec<usize> = here_now
        .iter()
        .enumerate()
        .filter(|(_, task)| requiring.contains(task))
        .map(|(i, _)| i)
        .collect();
    (!tasks.is_empty()).then_some(Arrival { place_name, tasks })
}

/// The one identifier every arrival is posted under, in the alerts'
/// namespace, which no re-plan cancels. One rather than one per place, so a
/// later arrival replaces an earlier one, and so the identifier never names
/// the place.
#[must_use]
pub fn arrival_identifier() -> String {
    format!("{ALERT_PREFIX}{}", NotificationKind::PlaceArrival.tag())
}

/// What the `place_arrival` notification says, as data; the client words it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArrivalNotice {
    /// [`arrival_identifier`].
    pub identifier: String,
    /// The one task's title, which is the body; `None` with more than one,
    /// when the body is the count.
    pub single_title: Option<String>,
    /// How many tasks it is about.
    pub task_count: u32,
    /// The task Mark Done acts on: the only one. With more, the button has no
    /// task to act on and Open "Here now" is the way in.
    pub entity: Option<EntityRef>,
    /// How loud: the catalog's level for the kind.
    pub level: InterruptionLevel,
}

/// The notice for an arrival about `tasks` (id and title each). It names the
/// tasks and carries no place id: the id paired with "arrived" would be a
/// presence value leaving the core (ADR-0051 §3).
#[must_use]
pub fn arrival_notice(tasks: &[(EntityRef, &str)]) -> ArrivalNotice {
    let only = match tasks {
        [one] => Some(one),
        _ => None,
    };
    ArrivalNotice {
        identifier: arrival_identifier(),
        single_title: only.map(|(_, title)| (*title).to_owned()),
        task_count: u32::try_from(tasks.len()).unwrap_or(u32::MAX),
        entity: only.map(|(id, _)| *id),
        level: NotificationKind::PlaceArrival.level(),
    }
}

/// Whether an arrival about `task_count` tasks may be posted on this device.
///
/// Evaluated and delivered on this device only: the kind's switch is a
/// device-scoped key, read from the catalog policy the last reconcile read
/// (`toggles`, each kind with whether it is on; the first entry for a kind
/// counts), and the kind is off unless that policy lists it on. Nothing is
/// posted while notifications are off (`notifications_on`) or not allowed by
/// the OS (`allows_scheduling`), nor for an arrival about no task.
#[must_use]
pub fn arrival_may_post(
    allows_scheduling: bool,
    notifications_on: bool,
    toggles: impl IntoIterator<Item = (NotificationKind, bool)>,
    task_count: usize,
) -> bool {
    allows_scheduling
        && notifications_on
        && task_count > 0
        && toggles
            .into_iter()
            .find(|(kind, _)| *kind == NotificationKind::PlaceArrival)
            .is_some_and(|(_, on)| on)
}

#[cfg(test)]
mod tests;
