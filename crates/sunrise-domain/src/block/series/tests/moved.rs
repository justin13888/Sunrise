use super::*;
use crate::routine_gen::PERIODS_BUILT;

/// However many occurrences were moved, a day is drawn in two walks of the
/// rule: one for the day, and one for all of them (#1570).
#[test]
fn moved_occurrences_are_found_in_one_walk_of_the_rule() {
    let tz = TimeZone::UTC;
    let day = window(at(2026, 3, 10, 0, 0), at(2026, 3, 11, 0, 0), &tz);
    let drawn = |moved: i64| {
        let mut s = series(
            SunriseTime::floating(at(2016, 1, 1, 9, 0)),
            SunriseTime::floating(at(2016, 1, 1, 10, 0)),
            "FREQ=DAILY",
        );
        for n in 1..=moved {
            // Each a week before the last, and every one moved to the day drawn.
            let on = at(2026, 3, 10, 9, 0)
                .checked_sub(jiff::Span::new().weeks(n))
                .unwrap();
            let x = BlockException {
                starts_at: Some(SunriseTime::floating(at(2026, 3, 10, 12, 0))),
                ends_at: Some(SunriseTime::floating(at(2026, 3, 10, 13, 0))),
                ..BlockException::default()
            };
            let key = OccurrenceKey::of_civil(on).into_string();
            s.exceptions.insert(key, x);
        }
        let before = PERIODS_BUILT.with(std::cell::Cell::get);
        let occ = expand_block(&s, day, &tz).unwrap();
        (occ.len(), PERIODS_BUILT.with(std::cell::Cell::get) - before)
    };
    let (none, one_walk) = drawn(0);
    assert_eq!(none, 1);
    let (some, one) = drawn(1);
    assert_eq!(some, 2);
    let (all, many) = drawn(200);
    assert_eq!(all, 201);
    assert!(one <= 2 * one_walk, "{one} for one, {one_walk} for none");
    assert_eq!(many, one, "200 moved cost what one does");
}

/// An exception at a key no expansion reaches, centuries on, applies to
/// nothing and takes no other with it.
#[test]
fn a_moved_key_out_of_reach_leaves_the_others_applied() {
    let tz = TimeZone::UTC;
    let mut s = series(
        SunriseTime::floating(at(2026, 3, 1, 9, 0)),
        SunriseTime::floating(at(2026, 3, 1, 10, 0)),
        "FREQ=DAILY",
    );
    let noon = BlockException {
        starts_at: Some(SunriseTime::floating(at(2026, 3, 10, 12, 0))),
        ends_at: Some(SunriseTime::floating(at(2026, 3, 10, 13, 0))),
        ..BlockException::default()
    };
    for key in ["2026-03-05T09:00", "2026-03-06T10:00", "9000-01-01T09:00"] {
        s.exceptions.insert(key.into(), noon.clone());
    }
    let day = window(at(2026, 3, 10, 0, 0), at(2026, 3, 11, 0, 0), &tz);
    let occ = expand_block(&s, day, &tz).unwrap();
    assert_eq!(keys(&occ), ["2026-03-10T09:00", "2026-03-05T09:00"]);
}
