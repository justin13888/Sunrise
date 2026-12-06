//! Ported from the arrival and "here now" cases of the Apple app's
//! `PlaceMonitorTests.swift` and `PlaceEditorTests.swift`.

use sunrise_id::EntityKind;

use super::*;

fn task(n: u8) -> EntityRef {
    EntityRef::new(EntityKind::Task, [n; 16])
}

const GYM: &str = "plc_01HZX4T7Q0000000000000000Z";
const OFFICE: &str = "plc_01HZX4T7Q0000000000000001Z";

#[test]
fn each_task_counts_once_per_place_it_names() {
    let a = vec![GYM.to_owned(), GYM.to_owned(), OFFICE.to_owned()];
    let b = vec![GYM.to_owned()];
    let counts = task_counts([&a, &b]);
    assert_eq!(counts.get(GYM), Some(&2));
    assert_eq!(counts.get(OFFICE), Some(&1));
    assert_eq!(counts.len(), 2);
}

#[test]
fn an_enter_is_about_the_requiring_tasks_here_now_lists() {
    let gym_only = [GYM.to_owned()];
    let office_only = [OFFICE.to_owned()];
    let (stretch, lift, file) = (task(1), task(2), task(3));
    let requirements = [
        (&stretch, &gym_only[..]),
        (&lift, &gym_only[..]),
        (&file, &office_only[..]),
    ];
    let catalogue = [(OFFICE, "Office"), (GYM, "Gym"), (GYM, "Later")];
    let here = [file, lift, task(9)];
    let got = arrival(GYM, requirements, catalogue, &here).unwrap();
    assert_eq!(got.place_name, "Gym", "the first catalogue entry names it");
    assert_eq!(got.tasks, [1], "only `lift` is both required and here now");
}

#[test]
fn an_enter_says_nothing_without_a_task_a_name_or_a_listed_task() {
    let gym_only = [GYM.to_owned()];
    let stretch = task(1);
    let requirements = [(&stretch, &gym_only[..])];
    assert_eq!(
        arrival(OFFICE, requirements, [(OFFICE, "Office")], &[stretch]),
        None,
        "no task requires it"
    );
    assert_eq!(
        arrival(GYM, requirements, [(OFFICE, "Office")], &[stretch]),
        None,
        "a deleted place"
    );
    assert_eq!(
        arrival(GYM, requirements, [(GYM, "Gym")], &[task(2)]),
        None,
        "not here now"
    );
}

#[test]
fn one_task_is_the_body_and_the_entity_and_no_place_id_is_carried() {
    let notice = arrival_notice(&[(task(1), "Stretch")]);
    assert_eq!(notice.identifier, "sunrise.alert.place_arrival");
    assert!(!notice.identifier.contains("plc_"));
    assert_eq!(notice.single_title.as_deref(), Some("Stretch"));
    assert_eq!(notice.task_count, 1);
    assert_eq!(notice.entity, Some(task(1)), "Mark Done acts on it");
    assert_eq!(notice.level, NotificationKind::PlaceArrival.level());
}

#[test]
fn more_tasks_are_a_count_with_no_entity() {
    let notice = arrival_notice(&[(task(1), "Stretch"), (task(2), "Lift")]);
    assert_eq!(notice.single_title, None);
    assert_eq!(notice.task_count, 2);
    assert_eq!(notice.entity, None);
}

/// `place_arrival` is off unless the policy lists it on, and nothing is
/// posted while notifications are off or not allowed, or about no task.
#[test]
fn an_arrival_posts_only_once_its_switch_is_on() {
    let on = [
        (NotificationKind::TaskReminder, false),
        (NotificationKind::PlaceArrival, true),
    ];
    assert!(arrival_may_post(true, true, on, 1));
    assert!(!arrival_may_post(true, true, [], 1), "no policy read yet");
    assert!(!arrival_may_post(
        true,
        true,
        [(NotificationKind::PlaceArrival, false)],
        1
    ));
    assert!(!arrival_may_post(false, true, on, 1));
    assert!(!arrival_may_post(true, false, on, 1));
    assert!(!arrival_may_post(true, true, on, 0));
}
