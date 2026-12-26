//! Blocks planned over generated clock changes: any zone, and a window whose
//! edge is on the change or near it (#1541).

use super::super::civil::{end_at, second_passes};
use super::*;
use jiff::tz::Offset;
use proptest::prelude::*;

/// Zones whose clocks go back by an hour, by half of one and by two, at
/// midnight and in the small hours.
const ZONES: [&str; 12] = [
    NY,
    "America/Havana",
    "America/Santiago",
    "America/St_Johns",
    "America/Sao_Paulo",
    "Antarctica/Troll",
    "Africa/Cairo",
    "Africa/Casablanca",
    "Asia/Beirut",
    "Atlantic/Azores",
    "Australia/Lord_Howe",
    "Europe/Berlin",
];

const QUARTER: i64 = 900;

/// The instants `zone`'s clocks go back in the forty years from 1987.
fn falls(zone: &TimeZone) -> Vec<i64> {
    let year = |y| TimeZone::UTC.to_timestamp(dt(date(y, 1, 1), 0, 0)).unwrap();
    zone.following(year(1987))
        .take_while(|c| c.timestamp() < year(2027))
        .filter(|c| {
            let before = Timestamp::from_second(c.timestamp().as_second() - 1).unwrap();
            zone.to_offset(before) > c.offset()
        })
        .map(|c| c.timestamp().as_second())
        .collect()
}

#[derive(Debug, Clone)]
struct Case {
    inputs: PlanInputs,
    intent: PlanIntent,
    /// The end asked for, for a drag of an end.
    asked: Option<i64>,
}

/// A time at `s`, epoch seconds: an instant, zoned in `zone`, or floating.
fn written(kind: u8, s: i64, zone: &str, reader: &TimeZone) -> SunriseTime {
    let ts = to_ts(s);
    match kind {
        0 => SunriseTime::instant(ts),
        1 => SunriseTime::floating(ts.to_zoned(reader.clone()).datetime()),
        _ => SunriseTime::zoned(ts.to_zoned(tz(zone)).datetime(), zone),
    }
}

fn tz(name: &str) -> TimeZone {
    TimeZone::get(name).unwrap()
}

prop_compose! {
    /// Four to eight blocks within three hours of a clock change, one of them
    /// dragged there, in a window with an edge on it or up to an hour away. The
    /// reader is in the zone that changes, or at a fixed offset from UTC.
    fn arb_case()(
        zone in prop::sample::select(&ZONES[..]),
        fall in any::<prop::sample::Index>(),
        abroad in prop::option::of(-12i8..=12),
        at_start in prop::bool::weighted(0.3),
        edge in prop_oneof![2 => Just(0i64), 1 => -4i64..=4],
        length in 12i64..=24,
        blocks in prop::collection::vec((-12i64..6, 1i64..9, 0u8..4, 0u8..4), 4..9),
        to in -12i64..6,
        resize in any::<bool>(),
    ) -> Case {
        let falls = falls(&tz(zone));
        let fall = falls[fall.index(falls.len())];
        let reader = abroad.map_or_else(|| tz(zone), |h| TimeZone::fixed(Offset::constant(h)));
        let edge = fall + edge * QUARTER;
        let (from, until) = if at_start {
            (edge, edge + length * QUARTER)
        } else {
            (edge - length * QUARTER, edge)
        };
        let day = (to_ts(from), to_ts(until));
        let mut inputs = PlanInputs {
            zone: reader.clone(),
            ..inputs(
                to_ts(from - 86_400),
                vec![PlanDay { date: D, day, plannable: day }],
            )
        };
        for (n, (start, long, start_kind, end_kind)) in blocks.into_iter().enumerate() {
            let s = fall + start * QUARTER;
            let block = pblock(
                u8::try_from(n).unwrap(),
                written(start_kind, s, zone, &reader),
                written(end_kind, s + long * QUARTER, zone, &reader),
                false,
            );
            // Stored as the domain stores one: not empty and not inverted.
            let read = |t: &SunriseTime| t.resolve_in(&reader).unwrap();
            if n == 0 || read(&block.starts_at) < read(&block.ends_at) {
                inputs.blocks.push(block);
            }
        }
        // The block dragged is an hour long and ends the day before.
        let to = fall + to * QUARTER;
        inputs.blocks[0].starts_at = written(2, to - 90_000, zone, &reader);
        inputs.blocks[0].ends_at = written(2, to - 86_400, zone, &reader);
        let asked = resize.then_some(to);
        let intent = if resize {
            PlanIntent::ResizeBlock {
                block: bid(0),
                occurrence: None,
                edge: Edge::End,
                to: SunriseTime::instant(to_ts(to)),
            }
        } else {
            PlanIntent::MoveBlock {
                block: bid(0),
                occurrence: None,
                to_start: written(2, to, zone, &reader),
            }
        };
        Case { inputs, intent, asked }
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: sunrise_test_seed::proptest_cases(512),
        rng_seed: sunrise_test_seed::proptest_rng_seed(),
        ..ProptestConfig::default()
    })]

    /// Read back as it is stored, no block a plan moves is shorter than it
    /// was, or than it was dragged to, and a rippled one keeps its length
    /// exactly.
    #[test]
    fn no_block_is_stored_shorter_than_it_was(case in arb_case()) {
        let diff = solve(&case.inputs, &case.intent).unwrap();
        let read = |t: &SunriseTime| t.resolve_in(&case.inputs.zone).unwrap().as_second();
        let length = |p: &PlanPosition| match p {
            PlanPosition::Slot { start, end } => read(end) - read(start),
            other => panic!("a block off the grid: {other:?}"),
        };
        prop_assert!(!diff.moves.is_empty());
        prop_assert!(diff.unscheduled.is_empty(), "a block has no no-time lane: {diff:#?}");
        for m in &diff.moves {
            let (was, is) = (length(&m.before), length(&m.after));
            prop_assert!(was > 0 && is >= was, "{was} became {is}: {m:#?}");
            if m.role == MoveRole::Rippled {
                prop_assert_eq!(is, was, "{:#?}", m);
            }
        }
        if let (Some(asked), PlanPosition::Slot { end, .. }) = (case.asked, &diff.moves[0].after) {
            prop_assert!(read(end) >= asked, "{:#?}", diff.moves[0]);
        }
        let after = apply(&case.inputs, &diff);
        prop_assert!(solve(&after, &case.intent).unwrap().is_empty());
    }
}

/// In every zone this build knows, around every change of its clock: the
/// second passes that meet an instant hold it exactly when it does not read
/// back, and the end written for it reads back, no earlier.
#[test]
fn every_zones_changes_are_written_as_they_read_back() {
    for name in jiff::tz::db().available() {
        let Ok(zone) = TimeZone::get(name.as_str()) else {
            continue;
        };
        let kind = SunriseTime::zoned(dt(D, 9, 0), name.as_str());
        let from = TimeZone::UTC
            .to_timestamp(dt(date(1880, 1, 1), 0, 0))
            .unwrap();
        let to = TimeZone::UTC
            .to_timestamp(dt(date(2040, 1, 1), 0, 0))
            .unwrap();
        for change in zone.following(from).take_while(|c| c.timestamp() < to) {
            let change = change.timestamp().as_second();
            for x in [-3600, -1, 0, 1, 900, 1800, 3599, 3600, 7200].map(|d| change + d) {
                let read = |t: &SunriseTime| t.resolve_in(&zone).unwrap().as_second();
                let held = !second_passes(&kind, (x, x), &zone).is_empty();
                let back = read(&super::super::civil::retime(&kind, x, &zone));
                assert_eq!(held, back != x, "{name} at {}", to_ts(x));
                let (end, e) = end_at(&kind, x, &zone);
                assert!(e >= x && read(&end) == e, "{name} at {}", to_ts(x));
            }
        }
    }
}
