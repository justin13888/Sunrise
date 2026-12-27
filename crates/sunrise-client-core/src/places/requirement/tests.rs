//! Ported from the Apple app's `TaskPlaceRequirementTests.swift`: the
//! editor's own rules, without a vault.

use sunrise_domain::{
    ConstraintSeverity, ScheduleConstraint, UnknownVariant, Unknowns, Weekday, WeekdaySet,
};
use sunrise_id::{EntityKind, EntityRef};

use super::*;

fn place(n: u8) -> EntityRef {
    EntityRef::new(EntityKind::Place, [n; 16])
}

fn at_place(places: &[EntityRef], severity: ConstraintSeverity) -> ScheduleConstraint {
    ScheduleConstraint {
        time_of_day: None,
        days_of_week: WeekdaySet::default(),
        date_range: None,
        at_place: places.to_vec(),
        severity,
        unknown: Unknowns::new(),
    }
}

fn hard(places: &[EntityRef]) -> ScheduleConstraint {
    at_place(places, ConstraintSeverity::Hard)
}

fn soft(places: &[EntityRef]) -> ScheduleConstraint {
    at_place(places, ConstraintSeverity::Soft)
}

fn on(day: Weekday, mut c: ScheduleConstraint) -> ScheduleConstraint {
    c.days_of_week = WeekdaySet::from_days([day]);
    c
}

/// `n` distinct place refs, none of them `place(1)` or `place(2)`.
fn refs(n: usize) -> Vec<EntityRef> {
    (0..n)
        .map(|i| place(100 + u8::try_from(i).unwrap()))
        .collect()
}

#[test]
fn an_untouched_requirement_writes_nothing() {
    let r = PlaceRequirement::new(vec![hard(&[place(1)])]);
    assert_eq!(r.edited(), None);
}

#[test]
fn a_first_place_is_written_as_a_place_only_constraint_at_the_picked_severity() {
    let mut r = PlaceRequirement::new(vec![]);
    assert_eq!(r.severity(), ConstraintSeverity::Hard, "defaults to hard");
    r.set_severity(ConstraintSeverity::Soft);
    r.add(place(1));
    r.add(place(1));
    assert_eq!(r.edited(), Some(&[soft(&[place(1)])][..]), "added once");
}

#[test]
fn more_places_widen_the_one_constraint_and_severity_rewrites_it() {
    let mut r = PlaceRequirement::new(vec![soft(&[place(1)])]);
    r.add(place(2));
    r.set_severity(ConstraintSeverity::Hard);
    assert_eq!(r.edited(), Some(&[hard(&[place(1), place(2)])][..]));
}

/// A constraint with a time or weekday dimension is not the editor's: a new
/// place goes into a constraint of its own, and the other is handed back
/// untouched.
#[test]
fn a_mixed_constraint_is_kept_and_a_new_place_gets_its_own() {
    let weekday = on(Weekday::Mo, hard(&[]));
    let mut r = PlaceRequirement::new(vec![weekday.clone()]);
    assert!(!r.has_owned_places());
    r.add(place(1));
    assert_eq!(r.edited(), Some(&[weekday, hard(&[place(1)])][..]));
}

/// A constraint carrying a field a newer build wrote is never the editor's.
#[test]
fn a_constraint_with_unknown_fields_is_never_owned() {
    let json = format!(
        r#"{{"at_place":["{}"],"severity":"hard","on_floor":3}}"#,
        place(1).to_str()
    );
    let newer: ScheduleConstraint = serde_json::from_str(&json).unwrap();
    assert!(!newer.unknown.is_empty());
    assert!(!is_place_only(&newer));
    assert!(is_place_only(&hard(&[place(1)])));
    assert!(!is_place_only(&hard(&[])));
}

/// Removing the last place drops a place-only constraint rather than writing
/// it empty, and takes a place off a mixed one, whose other dimensions stay.
#[test]
fn removing_a_place_takes_it_off_every_constraint_that_names_it() {
    let mixed = on(Weekday::Sa, hard(&[place(1), place(2)]));
    let mut r = PlaceRequirement::new(vec![soft(&[place(1)]), mixed]);
    r.remove(&place(1));
    assert_eq!(r.edited(), Some(&[on(Weekday::Sa, hard(&[place(2)]))][..]));
    assert_eq!(
        r.severity(),
        ConstraintSeverity::Soft,
        "the picker keeps what the removed constraint held"
    );
}

/// A place the catalogue does not hold is a deleted place, listed once, with
/// what can still be added beside it.
#[test]
fn a_ref_the_catalogue_lacks_reads_as_a_deleted_place() {
    let r = PlaceRequirement::new(vec![hard(&[place(1), place(2)]), hard(&[place(1)])]);
    let office = place(2);
    let rows = r.rows([(&office, "Office")]);
    assert_eq!(
        rows,
        vec![
            RequiredPlace {
                place: place(1),
                name: None
            },
            RequiredPlace {
                place: place(2),
                name: Some("Office".into())
            },
        ]
    );
    assert!(rows[0].is_deleted() && !rows[1].is_deleted());
    assert!(!r.is_addable(&office));
    assert!(r.is_addable(&place(3)));
}

/// The first catalogue entry for an id names it.
#[test]
fn the_first_catalogue_entry_for_an_id_wins() {
    let r = PlaceRequirement::new(vec![hard(&[place(1)])]);
    let gym = place(1);
    let rows = r.rows([(&gym, "Gym"), (&gym, "Later")]);
    assert_eq!(rows[0].name.as_deref(), Some("Gym"));
}

#[test]
fn a_severity_a_newer_client_wrote_is_offered_as_itself_and_kept() {
    let must = ConstraintSeverity::Unknown(UnknownVariant::new("must"));
    let mut r = PlaceRequirement::new(vec![at_place(&[place(1)], must.clone())]);
    assert_eq!(
        r.severity_choices(),
        vec![
            ConstraintSeverity::Hard,
            ConstraintSeverity::Soft,
            must.clone()
        ]
    );
    r.add(place(2));
    assert_eq!(
        r.edited(),
        Some(&[at_place(&[place(1), place(2)], must)][..])
    );
}

/// The owned constraint stops at the core's `MAX_AT_PLACE`, so a ninth place
/// cannot make the whole save fail validation.
#[test]
fn the_owned_constraint_stops_at_the_cores_place_limit() {
    let full = refs(MAX_PLACES_PER_CONSTRAINT);
    let mut r = PlaceRequirement::new(vec![hard(&full[..full.len() - 1])]);
    assert_eq!(r.add_limit(), None);
    r.add(*full.last().unwrap());
    assert_eq!(r.add_limit(), Some(PlaceAddLimit::Places));
    r.add(place(1));
    assert_eq!(
        r.edited(),
        Some(&[hard(&full)][..]),
        "the place past the limit is not added"
    );
    r.remove(&full[0]);
    assert_eq!(r.add_limit(), None, "removing one makes room again");
}

/// With no place-only constraint, a first place needs a constraint of its
/// own, which a task already at the core's `MAX_CONSTRAINTS` has no room for.
#[test]
fn a_first_place_waits_on_the_cores_constraint_limit() {
    let weekday = on(Weekday::Mo, hard(&[]));
    let mut r = PlaceRequirement::new(vec![weekday; MAX_TASK_CONSTRAINTS]);
    assert_eq!(r.add_limit(), Some(PlaceAddLimit::Constraints));
    r.add(place(1));
    assert_eq!(r.edited(), None);
}

/// A place-only constraint among a full set still takes places up to its own
/// limit: the constraint count only stops a first place.
#[test]
fn an_owned_constraint_among_a_full_set_names_the_place_limit() {
    let weekday = on(Weekday::Mo, hard(&[]));
    let mut held = vec![weekday; MAX_TASK_CONSTRAINTS - 1];
    held.push(hard(&[place(1)]));
    let mut r = PlaceRequirement::new(held);
    assert_eq!(r.add_limit(), None, "the owned constraint has room");
    r.add(place(2));
    assert_eq!(
        r.edited().and_then(<[_]>::last),
        Some(&hard(&[place(1), place(2)]))
    );
    for p in refs(MAX_PLACES_PER_CONSTRAINT - 2) {
        r.add(p);
    }
    assert_eq!(r.add_limit(), Some(PlaceAddLimit::Places));
}

/// The core reads every place-naming constraint as one requirement, hard
/// when any is: a hard mixed constraint keeps the task hard whatever the
/// owned one's picker says, and the editor says so.
#[test]
fn a_hard_constraint_the_editor_does_not_own_is_reported() {
    let mixed = on(Weekday::Sa, hard(&[place(2)]));
    let mut r = PlaceRequirement::new(vec![soft(&[place(1)]), mixed.clone()]);
    assert!(r.is_hard_elsewhere());
    r.set_severity(ConstraintSeverity::Hard);
    assert!(!r.is_hard_elsewhere(), "nothing to explain at Required");
    r.set_severity(ConstraintSeverity::Soft);
    r.remove(&place(2));
    assert!(!r.is_hard_elsewhere(), "the mixed one names no place now");

    let mut soft_mixed = mixed;
    soft_mixed.severity = ConstraintSeverity::Soft;
    let both_soft = PlaceRequirement::new(vec![soft(&[place(1)]), soft_mixed]);
    assert!(!both_soft.is_hard_elsewhere());
}

/// The limits are the domain's, not copies of them.
#[test]
fn the_limits_are_the_domains() {
    assert_eq!(MAX_PLACES_PER_CONSTRAINT, 8);
    assert_eq!(MAX_TASK_CONSTRAINTS, 16);
}

/// The whole list is written back, so a rule another device added while the
/// editor was open is in it, and one it removed is not.
#[test]
fn a_change_elsewhere_is_kept_beside_the_editors_own() {
    let (mo, tu, we) = (
        on(Weekday::Mo, hard(&[])),
        on(Weekday::Tu, hard(&[])),
        on(Weekday::We, hard(&[])),
    );
    let mut r = PlaceRequirement::new(vec![mo.clone(), tu.clone()]);
    r.constraints.push(we.clone());
    r.rebase(vec![mo.clone(), hard(&[place(1)])]);
    assert_eq!(
        r.edited(),
        Some(&[mo.clone(), we.clone(), hard(&[place(1)])][..])
    );

    // Untouched here, the stored list is taken as it is.
    let mut r = PlaceRequirement::new(vec![mo.clone()]);
    r.rebase(vec![tu.clone()]);
    assert_eq!(
        (r.constraints.clone(), r.edited()),
        (vec![tu.clone()], None)
    );

    // Both changed the one rule: what the user has on screen stays.
    let mut r = PlaceRequirement::new(vec![mo.clone()]);
    r.constraints = vec![tu.clone()];
    r.rebase(vec![we]);
    assert_eq!(r.edited(), Some(&[tu.clone()][..]));
    r.rebase(vec![tu]);
    assert_eq!(r.edited(), None, "its own save came back");
}

/// Any one place satisfies a requirement, so two that both name some stay one.
#[test]
fn places_added_on_two_devices_stay_one_requirement() {
    let mut r = PlaceRequirement::new(vec![hard(&[place(1), place(2)])]);
    r.add(place(3));
    r.rebase(vec![hard(&[place(1), place(4)])]);
    assert_eq!(
        r.constraints,
        [hard(&[place(1), place(3), place(4)])],
        "2 was removed there"
    );

    let mut r = PlaceRequirement::new(vec![hard(&[place(1), place(2)])]);
    r.remove(&place(1));
    r.rebase(vec![hard(&[place(1)])]);
    assert!(r.constraints.is_empty(), "each removed the other's");
}
