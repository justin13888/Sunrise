//! The task editor's place requirement: which places a task requires and how
//! strongly, written as an `at_place` scheduling constraint (ADR-0051 §2,
//! `docs/02-domain/places.md` §Requirement).
//!
//! The editor writes one constraint, the first that names places and nothing
//! else; places it adds go there, and its severity is the picker's. Every
//! other constraint — a time window, a weekday set, one carrying fields this
//! build does not know — is handed back exactly as it came, except that a
//! place removed here is removed from it too, so a deleted place can be taken
//! off a task whichever constraint names it. A constraint that named only
//! places and has none left is dropped rather than written empty.
//!
//! The other constraints in the list, a time window or a weekday set, are
//! edited by [`crate::constraint_rules`].
//!
//! Ported from the Apple app's `TaskPlaceRequirementModel.swift` with its
//! tests. A value: every edit returns the requirement it makes, so a client
//! that keeps it in view state sees each one.

use std::collections::HashSet;

use sunrise_domain::constraint::MAX_AT_PLACE;
use sunrise_domain::{ConstraintSeverity, PlannedFor, ScheduleConstraint, MAX_CONSTRAINTS};
use sunrise_id::EntityRef;

use crate::constraint_rules::outside_plan;

/// The most places one `at_place` may name: the core's `MAX_AT_PLACE`. A
/// save naming more fails validation and loses the sheet's other edits, so
/// the editor stops adding at it.
pub const MAX_PLACES_PER_CONSTRAINT: usize = MAX_AT_PLACE;

/// The most constraints one task may carry: the core's `MAX_CONSTRAINTS`. A
/// first place needs a constraint of its own, so it waits on this.
pub const MAX_TASK_CONSTRAINTS: usize = MAX_CONSTRAINTS;

/// Which core limit leaves [`PlaceRequirement::add`] no room, so the editor
/// can say the true one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlaceAddLimit {
    /// The owned constraint names [`MAX_PLACES_PER_CONSTRAINT`] places.
    Places,
    /// There is no owned constraint, and the task already carries
    /// [`MAX_TASK_CONSTRAINTS`] constraints, so a first place has nowhere to
    /// go.
    Constraints,
}

/// One place a task names, as the task editor lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequiredPlace {
    /// The `plc_` ref the task holds.
    pub place: EntityRef,
    /// The place's name, or `None` when the live catalogue has no such place:
    /// it was deleted, or it is another identity's and this vault cannot read
    /// it. Either way it reads `Unknown` and the editor offers to remove it
    /// (`docs/02-domain/places.md` §Deletion).
    pub name: Option<String>,
}

impl RequiredPlace {
    /// Whether the catalogue lacks this place.
    #[must_use]
    pub const fn is_deleted(&self) -> bool {
        self.name.is_none()
    }
}

/// A task's place requirement as the editor holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceRequirement {
    /// What the task held when the editor opened.
    pub seed: Vec<ScheduleConstraint>,
    /// The list as edited.
    pub constraints: Vec<ScheduleConstraint>,
    /// The severity a new place-only constraint starts with, while there is
    /// none to read it from.
    pub pending_severity: ConstraintSeverity,
    /// Where the task is planned, which a `hard` rule must allow; `None` for
    /// one with no plan, and for a routine.
    pub plan: Option<PlannedFor>,
}

/// Whether `constraint` names places and nothing else, so the editor may own
/// it. Unknown fields are a dimension a newer client wrote that this build
/// cannot see, so a constraint carrying one is never the editor's.
#[must_use]
pub fn is_place_only(constraint: &ScheduleConstraint) -> bool {
    !constraint.at_place.is_empty()
        && constraint.time_of_day.is_none()
        && constraint.days_of_week.is_empty()
        && constraint.date_range.is_none()
        && constraint.unknown.is_empty()
}

impl PlaceRequirement {
    /// The editor opened on a task holding `constraints`. A first place is
    /// `hard` until the picker says otherwise.
    #[must_use]
    pub fn new(constraints: Vec<ScheduleConstraint>) -> Self {
        Self {
            seed: constraints.clone(),
            constraints,
            pending_severity: ConstraintSeverity::Hard,
            plan: None,
        }
    }

    /// The constraint this editor writes, by index.
    fn owned(&self) -> Option<usize> {
        self.constraints.iter().position(is_place_only)
    }

    /// Every place the task names, in the order its constraints name them,
    /// each once, named by `catalogue` (the live places' ids and names; the
    /// first entry for an id wins).
    #[must_use]
    pub fn rows<'a>(
        &self,
        catalogue: impl IntoIterator<Item = (&'a EntityRef, &'a str)>,
    ) -> Vec<RequiredPlace> {
        let mut names: Vec<(&EntityRef, &str)> = Vec::new();
        for (id, name) in catalogue {
            if !names.iter().any(|(seen, _)| *seen == id) {
                names.push((id, name));
            }
        }
        let mut seen = HashSet::new();
        self.constraints
            .iter()
            .flat_map(|c| c.at_place.iter())
            .filter(|place| seen.insert(**place))
            .map(|place| RequiredPlace {
                place: *place,
                name: names
                    .iter()
                    .find(|(id, _)| *id == place)
                    .map(|(_, name)| (*name).to_owned()),
            })
            .collect()
    }

    /// Whether the task does not name `place` yet: the live places for which
    /// this holds are what the editor offers to add, in the catalogue's order.
    #[must_use]
    pub fn is_addable(&self, place: &EntityRef) -> bool {
        !self.names(place)
    }

    fn names(&self, place: &EntityRef) -> bool {
        self.constraints.iter().any(|c| c.at_place.contains(place))
    }

    /// How strongly the task requires its places: the owned constraint's
    /// severity, or the one a first place will be added with.
    #[must_use]
    pub fn severity(&self) -> ConstraintSeverity {
        self.owned().map_or_else(
            || self.pending_severity.clone(),
            |i| self.constraints[i].severity.clone(),
        )
    }

    /// Set the picker's severity: on the owned constraint, or for the first
    /// place while there is none.
    pub fn set_severity(&mut self, severity: ConstraintSeverity) {
        match self.owned() {
            Some(i) => self.constraints[i].severity = severity,
            None => self.pending_severity = severity,
        }
    }

    /// The severity picker's choices: hard and soft, and a severity a newer
    /// client wrote, offered as itself so saving without touching it keeps it.
    #[must_use]
    pub fn severity_choices(&self) -> Vec<ConstraintSeverity> {
        let mut choices = vec![ConstraintSeverity::Hard, ConstraintSeverity::Soft];
        let held = self.severity();
        if matches!(held, ConstraintSeverity::Unknown(_)) {
            choices.push(held);
        }
        choices
    }

    /// Whether the task names any place this editor can set the severity of.
    #[must_use]
    pub fn has_owned_places(&self) -> bool {
        self.owned().is_some()
    }

    /// Whether the requirement is `hard` whatever the picker says: the core
    /// reads a task's places as one requirement, `hard` when any constraint
    /// naming a place is (`TaskPlaceReq::of` in `sunrise-domain`). So a
    /// `hard` constraint this editor does not own — one that also sets a time
    /// window, say — keeps the task "not actionable here" while the picker
    /// says "Preferred".
    #[must_use]
    pub fn is_hard_elsewhere(&self) -> bool {
        if self.severity() == ConstraintSeverity::Hard {
            return false;
        }
        let owned = self.owned();
        self.constraints.iter().enumerate().any(|(i, c)| {
            Some(i) != owned && !c.at_place.is_empty() && c.severity == ConstraintSeverity::Hard
        })
    }

    /// The limit that stops another place, or `None` while there is room.
    #[must_use]
    pub fn add_limit(&self) -> Option<PlaceAddLimit> {
        match self.owned() {
            Some(i) if self.constraints[i].at_place.len() < MAX_PLACES_PER_CONSTRAINT => None,
            Some(_) => Some(PlaceAddLimit::Places),
            None if self.constraints.len() < MAX_TASK_CONSTRAINTS => None,
            None => Some(PlaceAddLimit::Constraints),
        }
    }

    /// Require `place` too. Any one of the owned constraint's places
    /// satisfies it, so this widens where the task can be done. Does nothing
    /// once [`Self::add_limit`] says there is no room, rather than write a
    /// list the core refuses, nor for a place the task already names.
    pub fn add(&mut self, place: EntityRef) {
        if self.add_limit().is_some() || self.names(&place) {
            return;
        }
        match self.owned() {
            Some(i) => self.constraints[i].at_place.push(place),
            None => self.constraints.push(ScheduleConstraint {
                time_of_day: None,
                days_of_week: sunrise_domain::WeekdaySet::default(),
                date_range: None,
                at_place: vec![place],
                severity: self.pending_severity.clone(),
                unknown: sunrise_domain::Unknowns::new(),
            }),
        }
    }

    /// Stop requiring `place`, wherever the task names it.
    pub fn remove(&mut self, place: &EntityRef) {
        // Should the last place go, the picker keeps showing what it held.
        self.pending_severity = self.severity();
        self.constraints = std::mem::take(&mut self.constraints)
            .into_iter()
            .filter_map(|mut constraint| {
                if !constraint.at_place.contains(place) {
                    return Some(constraint);
                }
                let was_place_only = is_place_only(&constraint);
                constraint.at_place.retain(|p| p != place);
                // One that named only places, and now names none, says nothing.
                (!(was_place_only && constraint.at_place.is_empty())).then_some(constraint)
            })
            .collect();
    }

    /// The task's list is now `stored`, changed by another device or by an
    /// undo. What the user changed here and has not written stays; every
    /// other rule is taken as it now is, so writing the whole list neither
    /// drops a rule added elsewhere nor brings back one removed there. A rule
    /// both changed keeps this editor's version, except that places both
    /// added to one requirement are all kept.
    pub fn rebase(&mut self, stored: Vec<ScheduleConstraint>) {
        let seed = std::mem::replace(&mut self.seed, stored);
        if self.constraints == seed {
            self.constraints.clone_from(&self.seed);
            return;
        }
        let stored = &self.seed;
        let mine = std::mem::take(&mut self.constraints);
        // Untouched here and gone there: removed or replaced elsewhere.
        let mut merged: Vec<_> = mine
            .iter()
            .filter(|c| !seed.contains(c) || stored.contains(c))
            .cloned()
            .collect();
        for (i, theirs) in stored.iter().enumerate() {
            if seed.contains(theirs) || merged.contains(theirs) {
                continue;
            }
            let was = seed.get(i).filter(|c| !stored.contains(c));
            let owned = is_place_only(theirs)
                .then(|| merged.iter().position(is_place_only))
                .flatten();
            if let Some(at) = owned {
                let owned = &mut merged[at];
                let was = was.map_or(&[][..], |c| &c.at_place);
                owned
                    .at_place
                    .retain(|p| !was.contains(p) || theirs.at_place.contains(p));
                for place in &theirs.at_place {
                    if !was.contains(place) && !owned.at_place.contains(place) {
                        owned.at_place.push(*place);
                    }
                }
                owned.at_place.truncate(MAX_PLACES_PER_CONSTRAINT);
                if owned.at_place.is_empty() {
                    merged.remove(at);
                }
                continue;
            }
            // The rule this one replaced was changed or removed here too.
            if was.is_some_and(|c| !mine.contains(c)) {
                continue;
            }
            if merged.len() < MAX_TASK_CONSTRAINTS {
                merged.push(theirs.clone());
            }
        }
        self.constraints = merged;
    }

    /// Whether the list is not what the task held.
    #[must_use]
    pub fn is_changed(&self) -> bool {
        self.constraints != self.seed
    }

    /// The whole constraint list to write, or `None` when nothing changed, so
    /// an edit that never touched it sends no `scheduling_constraints`, or
    /// when a rule in it is not finished
    /// ([`crate::constraint_rules::rule_problem`]) or does not allow the task's
    /// plan ([`crate::constraint_rules::outside_plan`]): the core refuses the whole
    /// list for one, and with it the editor's other changes.
    #[must_use]
    pub fn edited(&self) -> Option<&[ScheduleConstraint]> {
        (self.is_changed()
            && sunrise_domain::validate_constraint_list(&self.constraints).is_ok()
            && outside_plan(&self.constraints, self.plan.as_ref()).is_empty())
        .then_some(self.constraints.as_slice())
    }
}

#[cfg(test)]
mod tests;
