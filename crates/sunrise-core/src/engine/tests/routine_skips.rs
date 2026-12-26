//! Skipping and un-skipping one occurrence of a calendar routine, in every
//! order (#1465): a skip takes back whatever nobody worked on, one an un-skip
//! gave back included, an un-skip always gives the occurrence back, and an
//! occurrence a person edited is never lost to either.

use super::routine_merge::{
    after_completion, archived, assert_settled, at, daily_pair, edit, generate, key_of, live,
    paused, rule, settle, touch, HOUR_MS,
};
use super::*;
use proptest::prelude::*;
use sunrise_domain::OccurrenceKey;

fn skip(e: &Engine, db: &mut Db, id: EntityRef, key: &OccurrenceKey) {
    let occurrence_key = key.clone();
    e.apply(db, Command::SkipRoutineOccurrence { id, occurrence_key })
        .unwrap();
}

fn unskip(e: &Engine, db: &mut Db, id: EntityRef, key: &OccurrenceKey) {
    let occurrence_key = key.clone();
    e.apply(db, Command::UnskipRoutineOccurrence { id, occurrence_key })
        .unwrap();
}

/// An un-skip of an occurrence already due is undone by a skip, as often as
/// it is asked for.
#[test]
fn a_past_occurrence_is_skipped_again_after_an_unskip() {
    let (mut p, rid, ids) = daily_pair(|_| {});
    let key = key_of(&p.ea, &p.dba, rid, ids[1], 1);
    at(&p, NOW + 3 * DAY_MS);
    generate(&p.ea, &mut p.dba);
    for _ in 0..3 {
        skip(&p.ea, &mut p.dba, rid, &key);
        assert!(!live(&p.ea, &p.dba, ids[1]));
        settle(&mut p);
        assert!(!live(&p.eb, &p.dbb, ids[1]));
        unskip(&p.ea, &mut p.dba, rid, &key);
        settle(&mut p);
        assert!(live(&p.ea, &p.dba, ids[1]) && live(&p.eb, &p.dbb, ids[1]));
    }
    assert_settled(&mut p);
}

/// The same of one a person had deleted before it was skipped.
#[test]
fn a_deleted_occurrence_is_skipped_again_after_an_unskip() {
    for days in [0, 3] {
        let (mut p, rid, ids) = daily_pair(|_| {});
        let key = key_of(&p.ea, &p.dba, rid, ids[1], 1);
        at(&p, NOW + days * DAY_MS);
        p.ea.apply(&mut p.dba, Command::DeleteTask(ids[1])).unwrap();
        for _ in 0..2 {
            skip(&p.ea, &mut p.dba, rid, &key);
            settle(&mut p);
            assert!(!live(&p.ea, &p.dba, ids[1]) && !live(&p.eb, &p.dbb, ids[1]));
            unskip(&p.ea, &mut p.dba, rid, &key);
            settle(&mut p);
            assert!(live(&p.ea, &p.dba, ids[1]) && live(&p.eb, &p.dbb, ids[1]));
        }
        assert_settled(&mut p);
    }
}

/// A device that never held the occurrence skips it by its key. The one that
/// had given it back takes it back once it hears.
#[test]
fn a_skip_elsewhere_takes_back_what_an_unskip_gave() {
    let (mut p, rid, ids) = daily_pair(|_| {});
    let key = key_of(&p.ea, &p.dba, rid, ids[1], 1);
    at(&p, NOW + 3 * DAY_MS);
    skip(&p.ea, &mut p.dba, rid, &key);
    sync(&mut p);
    // Each gives it back; the first, later, does not hear of the skip after.
    unskip(&p.ea, &mut p.dba, rid, &key);
    unskip(&p.eb, &mut p.dbb, rid, &key);
    at(&p, NOW + 3 * DAY_MS + 1);
    skip(&p.eb, &mut p.dbb, rid, &key);
    settle(&mut p);
    assert!(!live(&p.ea, &p.dba, ids[1]) && !live(&p.eb, &p.dbb, ids[1]));
    assert_settled(&mut p);
}

/// A routine that is paused or archived still has the occurrences it had, and
/// one of those that is skipped comes back when the skip is undone.
#[test]
fn a_skip_of_a_stopped_routines_occurrence_is_undone() {
    let until = RoutinePatch {
        paused_until: Some(Some(SunriseTime::instant(ms_to_ts(NOW + 9 * DAY_MS)))),
        ..paused(true)
    };
    for (stop, days) in [
        (paused(true), 0),
        (paused(true), 3),
        (until.clone(), 0),
        (until, 3),
        (archived(true), 3),
    ] {
        let why = format!("{days} days on: {stop:?}");
        let (mut p, rid, ids) = daily_pair(|_| {});
        let key = key_of(&p.ea, &p.dba, rid, ids[1], 1);
        at(&p, NOW + days * DAY_MS);
        edit(&p.ea, &mut p.dba, rid, stop);
        settle(&mut p);
        assert!(live(&p.ea, &p.dba, ids[1]), "{why}");
        for _ in 0..2 {
            skip(&p.ea, &mut p.dba, rid, &key);
            settle(&mut p);
            assert!(!live(&p.ea, &p.dba, ids[1]), "{why}");
            unskip(&p.ea, &mut p.dba, rid, &key);
            assert!(live(&p.ea, &p.dba, ids[1]), "{why}");
            settle(&mut p);
            assert!(live(&p.ea, &p.dba, ids[1]), "{why}");
            assert!(live(&p.eb, &p.dbb, ids[1]), "{why}");
        }
        assert_settled(&mut p);
    }
}

/// An un-skip of a past occurrence the routine has no more, its rule having
/// changed since, takes the skip away and makes nothing.
#[test]
fn an_unskip_under_another_rule_makes_nothing() {
    let (mut p, rid, ids) = daily_pair(|_| {});
    let key = key_of(&p.ea, &p.dba, rid, ids[1], 1);
    at(&p, NOW + 3 * DAY_MS);
    skip(&p.ea, &mut p.dba, rid, &key);
    edit(&p.ea, &mut p.dba, rid, rule("FREQ=DAILY;INTERVAL=2"));
    if routine_of(&p.ea, &p.dba, rid).routine.is_skipped(&key) {
        unskip(&p.ea, &mut p.dba, rid, &key);
    }
    settle(&mut p);
    assert!(!live(&p.ea, &p.dba, ids[1]));
    assert_settled(&mut p);
}

/// Work done on an occurrence elsewhere wins over a second skip, as it does
/// over a first: the un-skip between them takes nothing from it.
#[test]
fn what_a_person_did_wins_over_a_second_skip() {
    for how in [
        "retitle",
        "note",
        "complete",
        "attach",
        "block",
        "focus",
        "dependency",
    ] {
        for (skipper_ms, person_ms) in [(9_000, 1), (1, 9_000)] {
            let (mut p, rid, ids) = daily_pair(|_| {});
            let key = key_of(&p.ea, &p.dba, rid, ids[1], 1);
            at(&p, NOW + 3 * DAY_MS);
            skip(&p.ea, &mut p.dba, rid, &key);
            unskip(&p.ea, &mut p.dba, rid, &key);
            sync(&mut p);
            set_clock(&p.ca, (NOW + 3 * DAY_MS + skipper_ms).cast_unsigned());
            set_clock(&p.cb, (NOW + 3 * DAY_MS + person_ms).cast_unsigned());
            skip(&p.ea, &mut p.dba, rid, &key);
            assert!(!live(&p.ea, &p.dba, ids[1]));
            touch(&p.eb, &mut p.dbb, how, ids[1]);
            sync(&mut p);
            assert!(live(&p.ea, &p.dba, ids[1]), "{how} at {person_ms}");
            at(&p, NOW + 4 * DAY_MS);
            settle(&mut p);
            assert!(live(&p.ea, &p.dba, ids[1]) && live(&p.eb, &p.dbb, ids[1]));
            assert_settled(&mut p);
        }
    }
}

/// An occurrence given back, taken back again by a skip, and then given up by
/// a change of the kind of rule is made again when the calendar rule returns:
/// the skip went with the series.
#[test]
fn a_new_series_has_the_occurrence_a_second_skip_took() {
    let (mut p, rid, ids) = daily_pair(|_| {});
    let key = key_of(&p.ea, &p.dba, rid, ids[3], 3);
    p.ea.apply(&mut p.dba, Command::DeleteTask(ids[3])).unwrap();
    skip(&p.ea, &mut p.dba, rid, &key);
    unskip(&p.ea, &mut p.dba, rid, &key);
    skip(&p.ea, &mut p.dba, rid, &key);
    assert!(!live(&p.ea, &p.dba, ids[3]));
    edit(&p.ea, &mut p.dba, rid, after_completion(3));
    edit(&p.ea, &mut p.dba, rid, rule("FREQ=DAILY"));
    assert!(live(&p.ea, &p.dba, ids[3]), "a gap");
    settle(&mut p);
    assert_settled(&mut p);
}

#[derive(Debug, Clone, Copy)]
enum Act {
    Skip,
    Unskip,
    Delete,
    Restore,
    Edit,
    Complete,
    Attach,
    Wait,
}

fn arb_act() -> impl Strategy<Value = Act> {
    prop_oneof![
        6 => Just(Act::Skip),
        6 => Just(Act::Unskip),
        2 => Just(Act::Delete),
        2 => Just(Act::Restore),
        1 => Just(Act::Edit),
        1 => Just(Act::Complete),
        1 => Just(Act::Attach),
        2 => Just(Act::Wait),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: sunrise_test_seed::proptest_cases(48),
        rng_seed: sunrise_test_seed::proptest_rng_seed(),
        failure_persistence: Some(Box::new(
            proptest::test_runner::FileFailurePersistence::Direct(
                "proptest-regressions/tests/routine_skips.txt",
            ),
        )),
        ..ProptestConfig::default()
    })]

    /// One occurrence, ahead or already due, and two connected devices that
    /// take turns with it. It is there after an un-skip or a restore, gone
    /// after a deletion, and gone after a skip unless a person worked on it.
    #[test]
    fn an_occurrence_is_there_when_the_last_act_says_so(
        past in any::<bool>(),
        acts in proptest::collection::vec((any::<bool>(), arb_act()), 1..14),
    ) {
        begin_case();
        let (mut p, rid, ids) = daily_pair(|_| {});
        let key = key_of(&p.ea, &p.dba, rid, ids[1], 1);
        let id = ids[1];
        let mut now = NOW + if past { 3 * DAY_MS } else { 0 };
        let (mut skipped, mut worked, mut there) = (false, false, true);
        for (first, act) in acts {
            now += 1;
            at(&p, now);
            {
                let (e, db) = if first {
                    (&p.ea, &mut p.dba)
                } else {
                    (&p.eb, &mut p.dbb)
                };
                match act {
                    Act::Skip if !skipped => {
                        skip(e, db, rid, &key);
                        skipped = true;
                        there &= worked;
                    }
                    Act::Unskip if skipped => {
                        unskip(e, db, rid, &key);
                        skipped = false;
                        there = true;
                    }
                    Act::Delete if there => {
                        e.apply(db, Command::DeleteTask(id)).unwrap();
                        there = false;
                    }
                    Act::Restore if !there => {
                        e.apply(db, Command::Restore(id)).unwrap();
                        there = true;
                    }
                    Act::Edit | Act::Complete | Act::Attach if there => {
                        let how = match act {
                            Act::Edit => "retitle",
                            Act::Complete => "complete",
                            _ => "attach",
                        };
                        touch(e, db, how, id);
                        worked = true;
                    }
                    Act::Wait => now += 30 * HOUR_MS,
                    _ => {}
                }
                prop_assert_eq!(live(e, db, id), there, "after {:?}", act);
            }
            at(&p, now);
            settle(&mut p);
            prop_assert_eq!(live(&p.ea, &p.dba, id), there, "settled after {:?}", act);
            prop_assert_eq!(live(&p.eb, &p.dbb, id), there, "settled after {:?}", act);
        }
        assert_settled(&mut p);
    }
}
