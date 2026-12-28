//! The place editors and the scheduling rules, lowered onto UniFFI:
//! [`sunrise_client_core::places::requirement`] (the task editor's `at_place`
//! requirement), with [`sunrise_client_core::constraint_rules`] over the same
//! list, and [`sunrise_client_core::places::editor`] (the Place editor's form
//! and its fixed point).
//!
//! Both are values across the seam: each edit takes the state and returns
//! the next one, so a client that keeps the state in view state sees every
//! change. Nothing is computed here.

use sunrise_client_core::constraint_rules::{self, RuleKind, RuleProblem};
use sunrise_client_core::places::editor::{self, PlaceFields, PlaceForm, PlaceWrite};
use sunrise_client_core::places::requirement::{
    self, PlaceAddLimit, PlaceRequirement, RequiredPlace,
};
use sunrise_domain::{ConstraintSeverity, PlannedFor, ScheduleConstraint, Weekday};
use sunrise_id::EntityRef;

use crate::dto::{Constraint, TimeValue};
use crate::places::{ApproxPosition, PlaceDraftIn, PlaceEdit, PlaceItem};

/// See [`sunrise_client_core::places::requirement::PlaceAddLimit`].
#[uniffi::remote(Enum)]
pub enum PlaceAddLimit {
    Places,
    Constraints,
}

/// Where a task is planned, for the rules that must allow it. See
/// [`sunrise_domain::PlannedFor::new`].
#[derive(Debug, Clone, uniffi::Record)]
pub struct RequirementPlan {
    /// The task's `planned_at`.
    pub planned_at: TimeValue,
    /// Whether the task is a routine's occurrence.
    pub of_routine: bool,
    /// The reader's zone. One the tzdb does not know checks nothing here; the
    /// core still does.
    pub tz: String,
}

/// A task's place requirement as the editor holds it. See
/// [`sunrise_client_core::places::requirement::PlaceRequirement`]. Hand it
/// back unchanged to each call.
#[derive(Debug, Clone, uniffi::Record)]
pub struct PlaceRequirementState {
    /// What the task held when the editor opened.
    pub seed: Vec<Constraint>,
    /// The list as edited.
    pub constraints: Vec<Constraint>,
    /// The severity a first place is added with.
    pub pending_severity: ConstraintSeverity,
    /// Where the task is planned; absent for one with no plan and for a
    /// routine.
    pub plan: Option<RequirementPlan>,
}

impl From<PlaceRequirementState> for PlaceRequirement {
    fn from(s: PlaceRequirementState) -> Self {
        Self {
            seed: s.seed.into_iter().map(ScheduleConstraint::from).collect(),
            constraints: s
                .constraints
                .into_iter()
                .map(ScheduleConstraint::from)
                .collect(),
            pending_severity: s.pending_severity,
            plan: s.plan.and_then(|p| {
                let reader = crate::editing::zone(&p.tz).ok()?;
                PlannedFor::new(Some(&p.planned_at.into()), p.of_routine, &reader)
            }),
        }
    }
}

impl PlaceRequirementState {
    fn new(r: &PlaceRequirement, plan: Option<RequirementPlan>) -> Self {
        Self {
            seed: r.seed.iter().map(Constraint::from).collect(),
            constraints: r.constraints.iter().map(Constraint::from).collect(),
            pending_severity: r.pending_severity.clone(),
            plan,
        }
    }
}

/// What the requirement's editor shows now.
#[derive(Debug, Clone, uniffi::Record)]
pub struct PlaceRequirementSummary {
    /// The picker's severity.
    pub severity: ConstraintSeverity,
    /// The picker's choices.
    pub severity_choices: Vec<ConstraintSeverity>,
    /// Whether the task names a place whose severity the picker sets.
    pub has_owned_places: bool,
    /// Whether another constraint keeps the requirement `hard`.
    pub is_hard_elsewhere: bool,
    /// The limit that stops another place; absent while there is room.
    pub add_limit: Option<PlaceAddLimit>,
    /// Whether the list is not what the task held.
    pub changed: bool,
    /// Whether there is room for another rule.
    pub can_add_rule: bool,
    /// The constraint list to write; absent when nothing changed, or while a
    /// rule in it is not finished or does not allow the task's plan.
    pub edited: Option<Vec<Constraint>>,
}

/// One place a task names. See
/// [`sunrise_client_core::places::requirement::RequiredPlace`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RequiredPlaceRow {
    /// The `plc_` ref the task holds.
    pub place: EntityRef,
    /// The place's name; absent when the catalogue lacks it.
    pub name: Option<String>,
    /// Whether the catalogue lacks it: deleted, or not this vault's to read.
    pub deleted: bool,
}

impl From<RequiredPlace> for RequiredPlaceRow {
    fn from(r: RequiredPlace) -> Self {
        Self {
            deleted: r.is_deleted(),
            place: r.place,
            name: r.name,
        }
    }
}

/// The core's limits on a requirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct PlaceRequirementLimits {
    /// The most places one `at_place` names.
    pub max_places_per_constraint: u32,
    /// The most constraints one task carries.
    pub max_constraints: u32,
}

fn edit(
    state: PlaceRequirementState,
    f: impl FnOnce(&mut PlaceRequirement),
) -> PlaceRequirementState {
    let plan = state.plan.clone();
    let mut r = PlaceRequirement::from(state);
    f(&mut r);
    PlaceRequirementState::new(&r, plan)
}

/// The editor opened on a task holding `constraints` and planned at `plan`.
#[uniffi::export]
#[must_use]
pub fn place_requirement_new(
    constraints: Vec<Constraint>,
    plan: Option<RequirementPlan>,
) -> PlaceRequirementState {
    let r = PlaceRequirement::new(constraints.into_iter().map(Into::into).collect());
    PlaceRequirementState::new(&r, plan)
}

/// What the editor shows for `state`.
#[uniffi::export]
#[must_use]
pub fn place_requirement_summary(state: PlaceRequirementState) -> PlaceRequirementSummary {
    let r = PlaceRequirement::from(state);
    PlaceRequirementSummary {
        severity: r.severity(),
        severity_choices: r.severity_choices(),
        has_owned_places: r.has_owned_places(),
        is_hard_elsewhere: r.is_hard_elsewhere(),
        add_limit: r.add_limit(),
        changed: r.is_changed(),
        can_add_rule: constraint_rules::can_add_rule(&r.constraints),
        edited: r
            .edited()
            .map(|list| list.iter().map(Constraint::from).collect()),
    }
}

/// Every place the task names, once each, named from `catalogue`.
#[uniffi::export]
#[must_use]
pub fn place_requirement_rows(
    state: PlaceRequirementState,
    catalogue: Vec<PlaceItem>,
) -> Vec<RequiredPlaceRow> {
    PlaceRequirement::from(state)
        .rows(catalogue.iter().map(|p| (&p.id, p.name.as_str())))
        .into_iter()
        .map(RequiredPlaceRow::from)
        .collect()
}

/// The live places the task does not name yet, in `catalogue`'s order.
#[uniffi::export]
#[must_use]
pub fn place_requirement_addable(
    state: PlaceRequirementState,
    catalogue: Vec<PlaceItem>,
) -> Vec<PlaceItem> {
    let r = PlaceRequirement::from(state);
    catalogue
        .into_iter()
        .filter(|p| r.is_addable(&p.id))
        .collect()
}

/// The task's list and plan changed under the editor. See
/// [`PlaceRequirement::rebase`].
#[uniffi::export]
#[must_use]
pub fn place_requirement_rebase(
    state: PlaceRequirementState,
    constraints: Vec<Constraint>,
    plan: Option<RequirementPlan>,
) -> PlaceRequirementState {
    let state = PlaceRequirementState { plan, ..state };
    edit(state, |r| {
        r.rebase(
            constraints
                .into_iter()
                .map(ScheduleConstraint::from)
                .collect(),
        );
    })
}

/// Set the picker's severity.
#[uniffi::export]
#[must_use]
pub fn place_requirement_set_severity(
    state: PlaceRequirementState,
    severity: ConstraintSeverity,
) -> PlaceRequirementState {
    edit(state, |r| r.set_severity(severity))
}

/// Require `place` too, while there is room.
#[uniffi::export]
#[must_use]
pub fn place_requirement_add(
    state: PlaceRequirementState,
    place: EntityRef,
) -> PlaceRequirementState {
    edit(state, |r| r.add(place))
}

/// Stop requiring `place`, wherever the task names it.
#[uniffi::export]
#[must_use]
pub fn place_requirement_remove(
    state: PlaceRequirementState,
    place: EntityRef,
) -> PlaceRequirementState {
    edit(state, |r| r.remove(&place))
}

/// See [`sunrise_client_core::constraint_rules::RuleKind`].
#[uniffi::remote(Enum)]
pub enum RuleKind {
    TimeOfDay,
    Weekdays,
    Dates,
}

/// See [`sunrise_client_core::constraint_rules::RuleProblem`].
#[uniffi::remote(Enum)]
pub enum RuleProblem {
    Empty,
    SameTimes,
    DatesReversed,
    Invalid,
    OutsidePlan,
}

/// One rule of the list, as the editor shows it.
#[derive(Debug, Clone, uniffi::Record)]
pub struct SchedulingRuleRow {
    /// Where it is in the list, which names it to the calls below.
    pub index: u32,
    /// The rule.
    pub rule: Constraint,
    /// It in words, places named: `09:00–12:00, weekdays`.
    pub phrase: String,
    /// What stops it from being saved.
    pub problem: Option<RuleProblem>,
}

/// `rule` in words, its places named from `catalogue`.
fn phrase(rule: &ScheduleConstraint, catalogue: &[PlaceItem], unnamed: &str) -> String {
    sunrise_domain::phrase::constraint_phrase(rule, &|id| {
        catalogue
            .iter()
            .find(|p| p.id == id)
            .map_or_else(|| unnamed.to_owned(), |p| p.name.clone())
    })
}

/// One constraint in words, whether it is a rule or a place on its own. How
/// strongly it holds is the caller's to say. See [`scheduling_rules`] for
/// `unnamed`.
#[uniffi::export]
#[must_use]
pub fn constraint_phrase(rule: Constraint, catalogue: Vec<PlaceItem>, unnamed: String) -> String {
    phrase(&ScheduleConstraint::from(rule), &catalogue, &unnamed)
}

/// Every rule in the list: each constraint that is not a place on its own.
/// `unnamed` is what a place `catalogue` lacks is called.
#[uniffi::export]
#[must_use]
pub fn scheduling_rules(
    state: PlaceRequirementState,
    catalogue: Vec<PlaceItem>,
    unnamed: String,
) -> Vec<SchedulingRuleRow> {
    let held = PlaceRequirement::from(state);
    let outside = constraint_rules::outside_plan(&held.constraints, held.plan.as_ref());
    let list = held.constraints;
    constraint_rules::rules(&list)
        .into_iter()
        .map(|i| SchedulingRuleRow {
            index: u32::try_from(i).unwrap_or(u32::MAX),
            phrase: phrase(&list[i], &catalogue, &unnamed),
            problem: constraint_rules::rule_problem(&list[i])
                .or_else(|| outside.contains(&i).then_some(RuleProblem::OutsidePlan)),
            rule: Constraint::from(&list[i]),
        })
        .collect()
}

/// Add a rule of `kind`, starting from the commonest answer; dates start on
/// `today`. Unchanged when there is no room.
#[uniffi::export]
#[must_use]
pub fn scheduling_rule_add(
    state: PlaceRequirementState,
    kind: RuleKind,
    today: jiff::civil::Date,
) -> PlaceRequirementState {
    edit(state, |r| {
        r.constraints = constraint_rules::add_rule(std::mem::take(&mut r.constraints), kind, today);
    })
}

/// Replace the rule at `index`.
#[uniffi::export]
#[must_use]
pub fn scheduling_rule_set(
    state: PlaceRequirementState,
    index: u32,
    rule: Constraint,
) -> PlaceRequirementState {
    edit(state, |r| {
        r.constraints = constraint_rules::set_rule(
            std::mem::take(&mut r.constraints),
            index as usize,
            rule.into(),
        );
    })
}

/// Take the rule at `index` out. A place it also names stays required.
#[uniffi::export]
#[must_use]
pub fn scheduling_rule_remove(state: PlaceRequirementState, index: u32) -> PlaceRequirementState {
    edit(state, |r| {
        r.constraints =
            constraint_rules::remove_rule(std::mem::take(&mut r.constraints), index as usize);
    })
}

/// `rule` with `day` added to its days, or taken out when it is there.
#[uniffi::export]
#[must_use]
pub fn scheduling_rule_toggle_day(rule: Constraint, day: Weekday) -> Constraint {
    let mut rule = ScheduleConstraint::from(rule);
    rule.days_of_week = constraint_rules::toggle_day(&rule.days_of_week, &day);
    Constraint::from(&rule)
}

/// The core's limits on a requirement, for the editor's message.
#[uniffi::export]
#[must_use]
pub fn place_requirement_limits() -> PlaceRequirementLimits {
    let wide = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    PlaceRequirementLimits {
        max_places_per_constraint: wide(requirement::MAX_PLACES_PER_CONSTRAINT),
        max_constraints: wide(requirement::MAX_TASK_CONSTRAINTS),
    }
}

/// The Place editor as filled in. See
/// [`sunrise_client_core::places::editor::PlaceForm`].
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PlaceEditorForm {
    /// The name as typed.
    pub name: String,
    /// Degrees; absent until a point is chosen.
    pub latitude: Option<f64>,
    /// Degrees; absent until a point is chosen.
    pub longitude: Option<f64>,
    /// Region radius in metres.
    pub radius_m: u32,
    /// The label as typed.
    pub address_label: String,
}

impl From<PlaceEditorForm> for PlaceForm {
    fn from(f: PlaceEditorForm) -> Self {
        Self {
            name: f.name,
            latitude: f.latitude,
            longitude: f.longitude,
            radius_m: f.radius_m,
            address_label: f.address_label,
        }
    }
}

impl From<PlaceForm> for PlaceEditorForm {
    fn from(f: PlaceForm) -> Self {
        Self {
            name: f.name,
            latitude: f.latitude,
            longitude: f.longitude,
            radius_m: f.radius_m,
            address_label: f.address_label,
        }
    }
}

fn fields(p: &PlaceItem) -> PlaceFields {
    PlaceFields {
        name: p.name.clone(),
        lat_e7: p.lat_e7,
        lon_e7: p.lon_e7,
        radius_m: p.radius_m,
        address_label: p.address_label.clone(),
    }
}

/// What saving the Place editor writes.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PlaceEditorWrite {
    /// `CreatePlace`.
    Create {
        /// The new place.
        draft: PlaceDraftIn,
    },
    /// `UpdatePlace`, with only what changed.
    Update {
        /// The edited place.
        id: EntityRef,
        /// The changed fields.
        edit: PlaceEdit,
    },
}

/// The form for a new place (`original` absent) or for editing `original`.
#[uniffi::export]
#[must_use]
pub fn place_editor_form(original: Option<PlaceItem>) -> PlaceEditorForm {
    PlaceForm::new(original.as_ref().map(fields).as_ref()).into()
}

/// The form's point in fixed point, when one is chosen and valid.
#[uniffi::export]
#[must_use]
pub fn place_editor_point(form: PlaceEditorForm) -> Option<ApproxPosition> {
    PlaceForm::from(form)
        .point()
        .map(|(lat_e7, lon_e7)| ApproxPosition { lat_e7, lon_e7 })
}

/// Whether the core would accept what the form holds.
#[uniffi::export]
#[must_use]
pub fn place_editor_can_save(form: PlaceEditorForm) -> bool {
    PlaceForm::from(form).can_save()
}

/// The form after a search result is chosen: its point, its name where the
/// form has none, and its address as the label.
#[uniffi::export]
#[must_use]
pub fn place_editor_choose(
    form: PlaceEditorForm,
    name: Option<String>,
    address: Option<String>,
    latitude: f64,
    longitude: f64,
) -> PlaceEditorForm {
    let mut f = PlaceForm::from(form);
    f.choose(name.as_deref(), address.as_deref(), latitude, longitude);
    f.into()
}

/// The write the form makes against `original`; absent when it cannot save
/// or nothing changed.
#[uniffi::export]
#[must_use]
pub fn place_editor_write(
    form: PlaceEditorForm,
    original: Option<PlaceItem>,
) -> Option<PlaceEditorWrite> {
    let held = original.as_ref().map(fields);
    match PlaceForm::from(form).write(held.as_ref())? {
        PlaceWrite::Create(d) => Some(PlaceEditorWrite::Create {
            draft: PlaceDraftIn {
                name: d.name,
                lat_e7: d.lat_e7,
                lon_e7: d.lon_e7,
                radius_m: Some(d.radius_m),
                address_label: d.address_label,
            },
        }),
        PlaceWrite::Update(p) => Some(PlaceEditorWrite::Update {
            id: original?.id,
            edit: PlaceEdit {
                name: p.name,
                lat_e7: p.lat_e7,
                lon_e7: p.lon_e7,
                radius_m: p.radius_m,
                clear_address_label: matches!(p.address_label, Some(None)),
                address_label: p.address_label.flatten(),
            },
        }),
    }
}

/// Degrees × 10⁷, rounded and clamped into `i32`.
#[uniffi::export]
#[must_use]
pub fn place_e7(degrees: f64) -> i32 {
    editor::e7(degrees)
}

/// Degrees of a fixed-point value.
#[uniffi::export]
#[must_use]
pub fn place_degrees(e7: i32) -> f64 {
    editor::degrees(e7)
}

/// The core's bounds on a Place's radius, and a new one's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct PlaceRadiusBounds {
    /// The smallest, in metres.
    pub min_m: u32,
    /// The largest.
    pub max_m: u32,
    /// What a new Place starts at.
    pub default_m: u32,
}

/// The radius bounds.
#[uniffi::export]
#[must_use]
pub fn place_radius_bounds() -> PlaceRadiusBounds {
    PlaceRadiusBounds {
        min_m: *editor::RADIUS_M.start(),
        max_m: *editor::RADIUS_M.end(),
        default_m: editor::NEW_RADIUS_M,
    }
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
            lat_e7: 10,
            lon_e7: 20,
            radius_m: 150,
            address_label: Some("Main St".into()),
            deleted: false,
        }
    }

    /// A requirement crosses the seam and back as itself, through every
    /// edit, and an untouched one writes nothing.
    #[test]
    fn a_requirement_round_trips_and_edits_across_the_seam() {
        let gym = place(1, "Gym");
        let office = place(2, "Office");
        let state = place_requirement_new(vec![], None);
        assert!(place_requirement_summary(state.clone()).edited.is_none());
        let state = place_requirement_set_severity(state, ConstraintSeverity::Soft);
        let state = place_requirement_add(state, gym.id);
        let summary = place_requirement_summary(state.clone());
        assert_eq!(summary.severity, ConstraintSeverity::Soft);
        assert!(summary.has_owned_places);
        let edited = summary.edited.unwrap();
        assert_eq!(edited.len(), 1);
        assert_eq!(edited[0].at_place, vec![gym.id]);
        let rows = place_requirement_rows(state.clone(), vec![office.clone()]);
        assert_eq!(
            rows,
            vec![RequiredPlaceRow {
                place: gym.id,
                name: None,
                deleted: true
            }]
        );
        let addable = place_requirement_addable(state.clone(), vec![gym.clone(), office.clone()]);
        assert_eq!(addable, vec![office]);
        let state = place_requirement_remove(state, gym.id);
        assert!(place_requirement_summary(state).edited.is_none());
        assert_eq!(place_requirement_limits().max_places_per_constraint, 8);
    }

    #[test]
    fn an_edit_crosses_as_an_update_naming_only_what_changed() {
        let gym = place(1, "Gym");
        let mut form = place_editor_form(Some(gym.clone()));
        assert_eq!(place_editor_write(form.clone(), Some(gym.clone())), None);
        form.address_label = String::new();
        form.radius_m = 300;
        assert_eq!(
            place_editor_write(form, Some(gym.clone())),
            Some(PlaceEditorWrite::Update {
                id: gym.id,
                edit: PlaceEdit {
                    radius_m: Some(300),
                    clear_address_label: true,
                    ..PlaceEdit::default()
                }
            })
        );
    }

    #[test]
    fn a_new_place_crosses_as_a_create_with_its_radius() {
        let form = place_editor_choose(
            place_editor_form(None),
            Some("Corner Gym".into()),
            Some("1 Main St".into()),
            1.0,
            2.0,
        );
        assert!(place_editor_can_save(form.clone()));
        assert_eq!(
            place_editor_point(form.clone()),
            Some(ApproxPosition {
                lat_e7: 10_000_000,
                lon_e7: 20_000_000
            })
        );
        assert_eq!(
            place_editor_write(form, None),
            Some(PlaceEditorWrite::Create {
                draft: PlaceDraftIn {
                    name: "Corner Gym".into(),
                    lat_e7: 10_000_000,
                    lon_e7: 20_000_000,
                    radius_m: Some(150),
                    address_label: Some("1 Main St".into()),
                }
            })
        );
        assert_eq!(place_e7(-180.0), -1_800_000_000);
        assert_eq!(place_radius_bounds().min_m, 50);
    }
}
