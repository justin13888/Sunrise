//! The routine editor's patch: an untouched form sends nothing, and a change
//! sends that field alone.

use super::*;
use jiff::civil::date;
use sunrise_domain::{NoteBody, Unknowns};
use sunrise_id::EntityKind;

fn routine() -> RoutineFields {
    RoutineFields {
        template: TaskTemplate {
            title: "Water the plants".into(),
            stream_id: None,
            contexts: vec![EntityRef::new(EntityKind::Context, [4; 16])],
            energy: None,
            priority: Some(3),
            estimated_duration_s: None,
            body: Some(NoteBody(vec![1, 2, 3])),
            target_offset: None,
            hard_due_offset: None,
            unknown: Unknowns::new(),
        },
        rrule: RRule::parse("FREQ=DAILY").unwrap(),
        timezone: "America/Toronto".into(),
        catchup_policy: RoutineCatchupPolicy::Skip,
        ends_at: None,
        starts_at: SunriseTime::floating(date(2026, 3, 2).at(9, 0, 0, 0)),
        shift_policy: ShiftPolicy::Pause,
    }
}

#[test]
fn an_untouched_routine_form_is_an_empty_patch() {
    let stored = routine();
    let patch = routine_patch(&stored, &routine_form(&stored)).unwrap();
    assert!(patch.template.is_none() && patch.rrule.is_none());
    assert!(patch.timezone.is_none() && patch.catchup_policy.is_none());
    assert!(patch.ends_at.is_none());
}

/// A title change replaces the whole template, so the template it sends is
/// the stored one with the title changed: contexts and body survive.
#[test]
fn a_routine_title_edit_keeps_the_rest_of_the_template() {
    let stored = routine();
    let mut form = routine_form(&stored);
    form.title = " Water the ferns ".into();
    let patch = routine_patch(&stored, &form).unwrap();
    let template = patch.template.expect("the template changed");
    assert_eq!(template.title, "Water the ferns");
    assert_eq!(template.contexts, stored.template.contexts);
    assert_eq!(template.body, stored.template.body);
    assert!(patch.rrule.is_none() && patch.timezone.is_none());
}

#[test]
fn a_routine_sends_the_rule_zone_and_end_only_when_they_change() {
    let stored = routine();
    let mut form = routine_form(&stored);
    form.rrule = RRule::parse("FREQ=WEEKLY;BYDAY=MO").unwrap();
    form.ends_at = Some(SunriseTime::all_day(date(2027, 1, 15)));
    let patch = routine_patch(&stored, &form).unwrap();
    assert!(patch.template.is_none());
    assert_eq!(patch.rrule, Some(form.rrule.clone()));
    assert_eq!(patch.ends_at, Some(form.ends_at.clone()));
    assert!(patch.timezone.is_none() && patch.catchup_policy.is_none());

    form.title.clear();
    assert_eq!(
        routine_patch(&stored, &form).unwrap_err(),
        EditorError::EmptyTitle
    );
}

/// The anchor is sent when its day, its time or its kind changes, and a
/// pinned one goes along with the routine's zone without being sent.
#[test]
fn a_routine_sends_its_anchor_only_when_it_moves() {
    let nine = date(2026, 3, 2).at(9, 0, 0, 0);
    let mut stored = routine();
    stored.timezone = "America/Toronto".into();
    stored.starts_at = SunriseTime::zoned(nine, "America/Toronto");

    let mut form = routine_form(&stored);
    form.timezone = "Asia/Tokyo".into();
    let patch = routine_patch(&stored, &form).unwrap();
    assert_eq!(patch.timezone.as_deref(), Some("Asia/Tokyo"));
    assert_eq!(patch.starts_at, None);

    form.starts_at = SunriseTime::zoned(date(2026, 3, 2).at(8, 0, 0, 0), "America/Toronto");
    assert_eq!(
        routine_patch(&stored, &form).unwrap().starts_at,
        Some(SunriseTime::zoned(
            date(2026, 3, 2).at(8, 0, 0, 0),
            "Asia/Tokyo"
        ))
    );
    for anchor in [
        SunriseTime::floating(nine),
        SunriseTime::all_day(nine.date()),
    ] {
        form.starts_at = anchor.clone();
        assert_eq!(
            routine_patch(&stored, &form).unwrap().starts_at,
            Some(anchor)
        );
    }

    let mut form = routine_form(&stored);
    form.shift_policy = ShiftPolicy::Skip;
    let patch = routine_patch(&stored, &form).unwrap();
    assert_eq!(patch.shift_policy, Some(ShiftPolicy::Skip));
    assert!(patch.starts_at.is_none() && patch.template.is_none());
}

/// A whole day has no time to stop at, so an end at a time becomes that whole
/// day: with the anchor, when the same day is picked again, and for an end
/// the routine already had. A routine at a time keeps its end's time.
#[test]
fn a_routine_made_all_day_keeps_its_last_day() {
    let last = date(2026, 3, 20);
    let five = SunriseTime::floating(last.at(17, 0, 0, 0));
    let mut stored = routine();
    stored.ends_at = Some(five.clone());

    let mut form = routine_form(&stored);
    form.starts_at = SunriseTime::floating(date(2026, 3, 3).at(9, 0, 0, 0));
    assert_eq!(routine_patch(&stored, &form).unwrap().ends_at, None);

    form.starts_at = SunriseTime::all_day(date(2026, 3, 2));
    let whole = Some(Some(SunriseTime::all_day(last)));
    assert_eq!(routine_patch(&stored, &form).unwrap().ends_at, whole);

    stored.starts_at = form.starts_at.clone();
    let form = routine_form(&stored);
    assert_eq!(routine_patch(&stored, &form).unwrap().ends_at, whole);

    stored.ends_at = None;
    assert_eq!(
        routine_patch(&stored, &routine_form(&stored))
            .unwrap()
            .ends_at,
        None
    );
}
