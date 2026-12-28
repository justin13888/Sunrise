//! The seam's editors and defer targets: the records cross both ways without
//! losing a kind, and an untouched form is an empty edit.

use super::*;
use jiff::civil::date;
use sunrise_domain::{Task, TaskState, Unknowns};
use sunrise_id::EntityKind;

const TZ: &str = "America/Toronto";

fn task(hard_due_at: Option<SunriseTime>) -> TaskItem {
    TaskItem::from(&Task {
        id: EntityRef::new(EntityKind::Task, [1; 16]),
        created_at: Timestamp::UNIX_EPOCH,
        updated_at: Timestamp::UNIX_EPOCH,
        title: "Renew passport".into(),
        body: None,
        stream_id: None,
        contexts: std::collections::BTreeSet::new(),
        state: TaskState::Todo,
        priority: Some(2),
        energy: None,
        estimated_duration_s: None,
        planned_at: None,
        target_at: None,
        hard_due_at,
        scheduling_constraints: Vec::new(),
        completed_at: None,
        deferred_count: 0,
        blocks: std::collections::BTreeSet::new(),
        blocked_by: std::collections::BTreeSet::new(),
        assignee: None,
        routine_id: None,
        routine_occurrence: None,
        hard_constraint_violated: false,
        reminder_lead_s: None,
        sort_order: None,
        triaged_at: None,
        cancel_reason: None,
        late_acknowledged_at: None,
        never_stale: false,
        archived: false,
        deleted: false,
        unknown: Unknowns::new(),
    })
}

fn is_empty(edit: &TaskEdit) -> bool {
    edit.title.is_none()
        && edit.set_priority.is_none()
        && !edit.clear_priority
        && edit.set_energy.is_none()
        && !edit.clear_energy
        && edit.set_estimated_duration_s.is_none()
        && !edit.clear_estimated_duration
        && edit.set_due_at.is_none()
        && !edit.clear_due_at
}

#[test]
fn an_untouched_task_form_is_an_empty_edit_and_a_title_edit_keeps_an_all_day_deadline() {
    let item = task(Some(SunriseTime::all_day(date(2026, 3, 13))));
    let form = task_editor_form(item.clone(), TZ.into()).unwrap();
    assert!(is_empty(
        &task_editor_edit(item.clone(), form.clone(), TZ.into()).unwrap()
    ));

    let mut renamed = form;
    renamed.title = "Renew passport now".into();
    let edit = task_editor_edit(item, renamed, TZ.into()).unwrap();
    assert_eq!(edit.title.as_deref(), Some("Renew passport now"));
    assert!(edit.set_due_at.is_none() && !edit.clear_due_at);
}

#[test]
fn a_moved_deadline_crosses_back_as_a_date() {
    let item = task(Some(SunriseTime::all_day(date(2026, 3, 13))));
    let mut form = task_editor_form(item.clone(), TZ.into()).unwrap();
    form.due_at = form.due_at.map(|p| PickedTime {
        ms: p.ms + 86_400_000,
        kind: None,
    });
    let edit = task_editor_edit(item, form, TZ.into()).unwrap();
    assert!(matches!(
        edit.set_due_at,
        Some(TimeValue::AllDay { date: d }) if d == date(2026, 3, 14)
    ));
}

#[test]
fn an_unknown_zone_is_refused_not_read_as_utc() {
    let item = task(None);
    assert!(matches!(
        task_editor_form(item, "Not/AZone".into()),
        Err(BindingError::BadTime { .. })
    ));
    assert!(matches!(
        today_capture_scheduled_at(0, "Not/AZone".into()),
        Err(BindingError::BadTime { .. })
    ));
}

#[test]
fn a_defer_keeps_the_plans_kind_across_the_seam() {
    // Saturday 2026-03-07 12:00 in Toronto.
    let now_ms = 1_772_902_800_000;
    let plan = TimeValue::Floating {
        civil: date(2026, 3, 7).at(9, 0, 0, 0),
    };
    let to = defer_time_value(Some(plan), 1, now_ms, TZ.into()).unwrap();
    assert!(matches!(
        to,
        TimeValue::Floating { civil } if civil == date(2026, 3, 8).at(9, 0, 0, 0)
    ));
    let hour = snooze_time_value(None, SnoozeSpan::OneHour, now_ms, TZ.into()).unwrap();
    assert!(matches!(hour, TimeValue::Instant { at } if at.as_millisecond() == 1_772_906_400_000));
    let today = today_capture_scheduled_at(now_ms, TZ.into()).unwrap();
    assert!(matches!(today, TimeValue::AllDay { date: d } if d == date(2026, 3, 7)));
    let tomorrow = scheduled_day_value(1, now_ms, TZ.into()).unwrap();
    assert!(matches!(tomorrow, TimeValue::AllDay { date: d } if d == date(2026, 3, 8)));
    let picked = scheduled_time_value(1_772_902_800_000, None, TZ.into()).unwrap();
    assert!(matches!(picked, TimeValue::Floating { .. }));
}

fn routine() -> RoutineItem {
    RoutineItem::from(&sunrise_domain::Routine {
        id: EntityRef::new(EntityKind::Routine, [2; 16]),
        created_at: Timestamp::UNIX_EPOCH,
        updated_at: Timestamp::UNIX_EPOCH,
        template: TaskTemplate {
            title: "Water the plants".into(),
            stream_id: None,
            contexts: vec![EntityRef::new(EntityKind::Context, [3; 16])],
            energy: None,
            priority: None,
            estimated_duration_s: None,
            body: None,
            target_offset: None,
            hard_due_offset: Some(sunrise_domain::CivilOffset::new(1, None)),
            unknown: Unknowns::new(),
        },
        rrule: RRule::parse("FREQ=DAILY").unwrap(),
        timezone: TZ.into(),
        starts_at: Timestamp::UNIX_EPOCH.into(),
        ends_at: None,
        scheduling_constraints: Vec::new(),
        skipped_keys: Vec::new(),
        catchup_policy: RoutineCatchupPolicy::Skip,
        grace_window_s: None,
        forgiveness_enabled: true,
        shift_policy: sunrise_domain::ShiftPolicy::Pause,
        streak_keys: Vec::new(),
        paused: false,
        paused_until: None,
        archived: false,
        deleted: false,
        unknown: Unknowns::new(),
    })
}

#[test]
fn a_routine_form_sends_only_what_changed() {
    let item = routine();
    let form = routine_editor_form(item.clone());
    let edit = routine_editor_edit(item.clone(), form.clone()).unwrap();
    assert!(edit.template.is_none() && edit.rrule.is_none() && edit.timezone.is_none());
    assert!(edit.catchup_policy.is_none() && edit.set_ends_at.is_none() && !edit.clear_ends_at);

    let mut renamed = form;
    renamed.title = "Water the ferns".into();
    let edit = routine_editor_edit(item, renamed).unwrap();
    let template = edit.template.expect("the title changed");
    assert_eq!(template.title, "Water the ferns");
    assert_eq!(
        template.contexts.len(),
        1,
        "the contexts the form hides survive"
    );
    assert_eq!(
        template.hard_due_offset.map(|o| (o.days, o.minute_of_day)),
        Some((1, None)),
        "and so do the deadlines"
    );
}

/// A routine another device changed while the editor was open: the save
/// writes the user's change over the routine as it is now.
#[test]
fn a_routine_saved_after_a_change_elsewhere_keeps_that_change() {
    let opened = routine();
    let mut form = routine_editor_form(opened.clone());
    form.title = "Water the ferns".into();
    let mut stored = opened.clone();
    stored.template.priority = Some(2);
    stored.template.contexts.clear();
    stored.template.target_offset = stored.template.hard_due_offset.take();
    stored.timezone = "Europe/Paris".into();

    let edit = routine_editor_edit_onto(opened, form, stored).unwrap();
    let template = edit.template.expect("the title changed");
    assert_eq!(template.title, "Water the ferns");
    assert_eq!(template.priority, Some(2));
    assert!(template.contexts.is_empty());
    assert!(template.hard_due_offset.is_none() && template.target_offset.is_some());
    assert!(edit.timezone.is_none() && edit.rrule.is_none() && edit.catchup_policy.is_none());
}

/// The anchor and both deadlines go out through the form and come back as the
/// record the core stores, and one put back as it was is no edit.
#[test]
fn a_routine_form_edits_the_anchor_the_deadlines_and_the_shift_policy() {
    let item = routine();
    let mut form = routine_editor_form(item.clone());
    let opened = form.clone();
    let ms = routine_anchor_ms(form.starts_at_time.clone().unwrap(), TZ.into())
        .unwrap()
        .unwrap();

    form.starts_at_time = Some(routine_anchor(ms, true, None, TZ.into()).unwrap());
    form.shift_policy = Some(ShiftPolicy::ShiftTz);
    form.target_offset = Some(DeadlineOffset {
        days: 0,
        minute_of_day: Some(18 * 60),
        extra: None,
    });
    form.hard_due_offset = None;
    let edit = routine_editor_edit(item.clone(), form).unwrap();
    assert!(matches!(
        edit.set_starts_at_time,
        Some(TimeValue::AllDay { .. })
    ));
    assert_eq!(edit.shift_policy, Some(ShiftPolicy::ShiftTz));
    let template = edit.template.unwrap();
    assert_eq!(
        template.target_offset.map(|o| (o.days, o.minute_of_day)),
        Some((0, Some(1080)))
    );
    assert!(template.hard_due_offset.is_none());

    let edit = routine_editor_edit(item, opened).unwrap();
    assert!(edit.set_starts_at_time.is_none() && edit.shift_policy.is_none());
}

/// A picker works on the reader's clock and a routine on its own: nine picked
/// in Toronto for a routine pinned to Tokyo is nine in Tokyo, and shows as nine.
#[test]
fn a_picked_anchor_keeps_its_wall_clock_in_any_zone() {
    let nine = date(2026, 3, 9).at(9, 0, 0, 0);
    let ms = nine.in_tz(TZ).unwrap().timestamp().as_millisecond();
    let pinned = routine_anchor(ms, false, Some("Asia/Tokyo".into()), TZ.into()).unwrap();
    assert!(matches!(
        &pinned,
        TimeValue::Zoned { civil, tz } if *civil == nine && tz == "Asia/Tokyo"
    ));
    assert_eq!(routine_anchor_ms(pinned, TZ.into()).unwrap(), Some(ms));
    let floating = routine_anchor(ms, false, None, TZ.into()).unwrap();
    assert!(matches!(floating, TimeValue::Floating { civil } if civil == nine));
    let day = routine_anchor(ms, true, Some("Asia/Tokyo".into()), TZ.into()).unwrap();
    assert!(matches!(day, TimeValue::AllDay { date } if date == nine.date()));
    assert!(routine_anchor(ms, false, Some("Not/AZone".into()), TZ.into()).is_err());
}

/// The form's check is the one a save is refused by: earlier the same day.
#[test]
fn a_deadline_before_its_task_starts_is_early() {
    let evening = TimeValue::Floating {
        civil: date(2026, 3, 9).at(20, 0, 0, 0),
    };
    let day = TimeValue::AllDay {
        date: date(2026, 3, 9),
    };
    let five = |days| DeadlineOffset {
        days,
        minute_of_day: Some(17 * 60),
        extra: None,
    };
    assert!(routine_offset_is_early(five(0), evening.clone()));
    assert!(!routine_offset_is_early(five(1), evening.clone()));
    assert!(!routine_offset_is_early(five(0), day));
    let whole = DeadlineOffset {
        minute_of_day: None,
        ..five(0)
    };
    assert!(!routine_offset_is_early(whole, evening));
}
