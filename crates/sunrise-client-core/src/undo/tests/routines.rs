//! The inverses of a routine's edits and skips.

use super::*;
use sunrise_domain::{
    CivilOffset, RRule, RoutineCatchupPolicy, RoutinePatch, RoutineScope, ShiftPolicy, SunriseTime,
    TaskTemplate,
};

/// The daily routine the tests edit.
pub(super) fn routine(n: u8) -> Routine {
    Routine {
        id: rid(n),
        created_at: jiff::Timestamp::UNIX_EPOCH,
        updated_at: jiff::Timestamp::UNIX_EPOCH,
        template: TaskTemplate {
            title: "Water plants".into(),
            stream_id: Some(sid(1)),
            contexts: Vec::new(),
            energy: None,
            priority: None,
            estimated_duration_s: None,
            body: None,
            target_offset: Some(CivilOffset::new(1, None)),
            hard_due_offset: None,
            unknown: Unknowns::new(),
        },
        rrule: RRule::parse("FREQ=DAILY").expect("valid rrule"),
        timezone: "UTC".into(),
        starts_at: SunriseTime::zoned(jiff::civil::date(2026, 3, 2).at(9, 0, 0, 0), "UTC"),
        ends_at: Some(SunriseTime::all_day(jiff::civil::date(2026, 9, 1))),
        scheduling_constraints: Vec::new(),
        skipped_keys: vec!["2026-03-04T09:00".into()],
        catchup_policy: RoutineCatchupPolicy::Queue,
        grace_window_s: Some(600),
        forgiveness_enabled: true,
        shift_policy: ShiftPolicy::Skip,
        streak_keys: Vec::new(),
        paused: false,
        paused_until: None,
        archived: false,
        deleted: false,
        unknown: Unknowns::new(),
    }
}

/// The patch that undoes `patch`, applied to [`routine`].
fn undone(patch: RoutinePatch) -> RoutinePatch {
    let rows = Rows {
        routines: vec![routine(1)],
        ..Rows::default()
    };
    let cmd = Command::UpdateRoutine {
        id: rid(1),
        scope: RoutineScope::All,
        patch,
    };
    match invert(&rows, &[cmd]).expect("invertible").pop() {
        Some(Command::UpdateRoutine { id, scope, patch }) => {
            assert_eq!((id, scope), (rid(1), RoutineScope::All));
            patch
        }
        other => panic!("{other:?}"),
    }
}

/// Undo puts back every field an edit of a routine can write, the policies
/// included: applying an edit of all of them and then its inverse gives the
/// routine as it was.
#[test]
fn undo_puts_back_every_field_of_a_routine() {
    let was = routine(1);
    let edit = RoutinePatch {
        template: Some(TaskTemplate {
            title: "Water the garden".into(),
            target_offset: None,
            ..was.template.clone()
        }),
        rrule: Some(RRule::parse("FREQ=WEEKLY").unwrap()),
        timezone: Some("Europe/Berlin".into()),
        starts_at: Some(SunriseTime::floating(
            jiff::civil::date(2026, 3, 3).at(7, 0, 0, 0),
        )),
        ends_at: Some(None),
        scheduling_constraints: Some(vec![sunrise_domain::ScheduleConstraint {
            time_of_day: None,
            days_of_week: sunrise_domain::WeekdaySet::default(),
            date_range: None,
            at_place: vec![EntityRef::new(EntityKind::Place, [7; 16])],
            severity: sunrise_domain::ConstraintSeverity::Hard,
            unknown: Unknowns::new(),
        }]),
        catchup_policy: Some(RoutineCatchupPolicy::Merge),
        grace_window_s: Some(None),
        forgiveness_enabled: Some(false),
        paused: Some(true),
        paused_until: Some(Some(SunriseTime::all_day(jiff::civil::date(2026, 4, 1)))),
        archived: Some(true),
        shift_policy: Some(ShiftPolicy::Unchanged),
    };
    let back = undone(edit.clone());
    let mut now = was.clone();
    edit.apply_to(&mut now, was.updated_at).unwrap();
    assert_ne!(now, was);
    back.apply_to(&mut now, was.updated_at).unwrap();
    assert_eq!(now, was);

    // And only those: a field the edit leaves is not written back.
    let back = undone(RoutinePatch {
        shift_policy: Some(ShiftPolicy::Pause),
        ..RoutinePatch::default()
    });
    let only = RoutinePatch {
        shift_policy: Some(ShiftPolicy::Skip),
        ..RoutinePatch::default()
    };
    assert_eq!(format!("{back:?}"), format!("{only:?}"));
}

/// A rule of the other kind moves the anchor up to today, so undoing one puts
/// the anchor back with the rule.
#[test]
fn undoing_a_change_of_kind_puts_the_anchor_back() {
    let back = undone(RoutinePatch {
        rrule: Some(RRule::after_completion(
            3,
            sunrise_domain::CompletionUnit::Day,
        )),
        ..RoutinePatch::default()
    });
    assert_eq!(back.rrule, Some(routine(1).rrule));
    assert_eq!(back.starts_at, Some(routine(1).starts_at));
}

/// A skip and an un-skip undo each other; a skip of an occurrence already
/// skipped changes nothing, so there is nothing to undo.
#[test]
fn a_skip_and_an_unskip_undo_each_other() {
    let rows = Rows {
        routines: vec![routine(1)],
        ..Rows::default()
    };
    let skip = |key: &str| Command::SkipRoutineOccurrence {
        id: rid(1),
        occurrence_key: key.into(),
    };
    let unskip = |key: &str| Command::UnskipRoutineOccurrence {
        id: rid(1),
        occurrence_key: key.into(),
    };
    let one = |cmd| format!("{:?}", invert(&rows, &[cmd]).expect("invertible"));
    assert_eq!(
        one(skip("2026-03-05T09:00")),
        format!("{:?}", vec![unskip("2026-03-05T09:00")])
    );
    assert_eq!(
        one(unskip("2026-03-04T09:00")),
        format!("{:?}", vec![skip("2026-03-04T09:00")])
    );
    assert!(invert(&rows, &[skip("2026-03-04T09:00")]).is_err());
}
