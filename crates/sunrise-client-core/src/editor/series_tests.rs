//! One rule for every edit that reaches more than one event of a series
//! (#1544), over generated edits on the nights a clock changes and on
//! ordinary ones: every other event changes by exactly what was asked, the
//! edited one shows what was picked, and saving an untouched form changes
//! nothing. The planner's drags are held to the same rule by
//! `sunrise_domain::planner`'s own tests.

use super::*;
use crate::calendar::moved_block_patch;
use crate::civil::reader_zone;
use jiff::civil::{date, Date, DateTime};
use jiff::{SignedDuration, Span};
use proptest::prelude::*;
use sunrise_domain::RRule;

/// Each zone with its clock changes of 2026 and an ordinary day. Havana's
/// clock changes at midnight: 00:00 is skipped in March, and 00:00-01:00
/// happens twice in November. Kolkata's never does.
const NIGHTS: [(&str, Date); 14] = [
    ("America/New_York", date(2026, 3, 8)),
    ("America/New_York", date(2026, 11, 1)),
    ("America/New_York", date(2026, 7, 8)),
    ("Australia/Lord_Howe", date(2026, 4, 5)),
    ("Australia/Lord_Howe", date(2026, 10, 4)),
    ("Australia/Lord_Howe", date(2026, 7, 8)),
    ("Europe/London", date(2026, 3, 29)),
    ("Europe/London", date(2026, 10, 25)),
    ("Europe/London", date(2026, 7, 8)),
    ("America/Havana", date(2026, 3, 8)),
    ("America/Havana", date(2026, 11, 1)),
    ("America/Havana", date(2026, 7, 8)),
    ("Asia/Kolkata", date(2026, 3, 8)),
    ("Asia/Kolkata", date(2026, 11, 1)),
];

/// What the person does to the event.
#[derive(Debug, Clone, Copy)]
enum Edit {
    /// The start picker, the end picker or both, each by so many minutes.
    Form(Option<i64>, Option<i64>),
    /// `block move` with no `--to`: the start by so many minutes.
    MoveWhole(i64),
}

fn edits() -> impl Strategy<Value = Edit> {
    // Mostly within the few hours round a change, in five-minute steps.
    let by = || prop_oneof![3 => -36i64..=36, 1 => -160i64..=160].prop_map(|m| m * 5);
    prop_oneof![
        by().prop_map(|s| Edit::Form(Some(s), None)),
        by().prop_map(|e| Edit::Form(None, Some(e))),
        (by(), by()).prop_map(|(s, e)| Edit::Form(Some(s), Some(e))),
        by().prop_map(Edit::MoveWhole),
    ]
}

/// The clock of the series' zone, and what it says of moments.
struct Clock(TimeZone);

impl Clock {
    /// When a stored clock time is, that night.
    fn at(&self, civil: DateTime) -> i64 {
        let at = self.0.to_zoned(civil).unwrap().timestamp();
        at.as_millisecond()
    }

    fn read(&self, at: i64) -> DateTime {
        instant(at).unwrap().to_zoned(self.0.clone()).datetime()
    }

    /// Whether the night skips this clock time, so it is shown as another.
    fn skips(&self, civil: DateTime) -> bool {
        self.read(self.at(civil)) != civil
    }

    /// Whether the moment is in the second pass of a repeated hour, which no
    /// clock time says.
    fn repeats(&self, at: i64) -> bool {
        self.at(self.read(at)) != at
    }

    /// How far the form moved a bound stored as `stored` by picking `at`: the
    /// distance on the clock from what it showed. From a skipped time, which
    /// is on no clock, it is the time that passed.
    fn asked(&self, stored: DateTime, at: i64) -> SignedDuration {
        if self.skips(stored) {
            SignedDuration::from_millis(at - self.at(stored))
        } else {
            self.read(at).duration_since(stored)
        }
    }
}

fn civil(t: &SunriseTime) -> DateTime {
    match t {
        SunriseTime::Zoned { civil, .. } | SunriseTime::Floating { civil } => *civil,
        other => panic!("{other:?} has no clock time"),
    }
}

fn series(starts_at: SunriseTime, ends_at: SunriseTime) -> Block {
    Block {
        rrule: Some(RRule::parse("FREQ=DAILY").unwrap()),
        ..super::tests::block(starts_at, ends_at)
    }
}

/// The clock times an event `days` after the anchor has.
fn event_of(anchor: &Block, days: i64) -> (DateTime, DateTime) {
    let on = |t| civil(t).checked_add(Span::new().days(days)).unwrap();
    (on(&anchor.starts_at), on(&anchor.ends_at))
}

fn patched(b: &Block, patch: &BlockPatch) -> Block {
    let mut b = b.clone();
    if let Some(t) = &patch.starts_at {
        b.starts_at = t.clone();
    }
    if let Some(t) = &patch.ends_at {
        b.ends_at = t.clone();
    }
    b
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    #[test]
    fn an_edit_moves_a_series_by_what_was_asked(
        (zone, night) in prop::sample::select(&NIGHTS[..]),
        zoned in any::<bool>(),
        // Five-minute steps, mostly in the hours round a change.
        starts in prop_oneof![3 => 0i64..48, 1 => 0i64..288],
        lasts in 1i64..=48,
        edit in edits(),
        all_events in any::<bool>(),
    ) {
        let clock = Clock(reader_zone(zone).unwrap());
        let start = night.at(0, 0, 0, 0).checked_add(Span::new().minutes(starts * 5)).unwrap();
        let end = start.checked_add(Span::new().minutes(lasts * 5)).unwrap();
        let time = |t| if zoned { SunriseTime::zoned(t, zone) } else { SunriseTime::floating(t) };
        let event = series(time(start), time(end));
        // *All events* moves an anchor a week before; *this and following*
        // starts the series at the event.
        let days = if all_events { 7 } else { 0 };
        let back = |t: DateTime| time(t.checked_sub(Span::new().days(days)).unwrap());
        let anchor = series(back(start), back(end));

        let form = block_form(&event, &clock.0);
        let same = series_patch(&event, &anchor, &form, &clock.0).unwrap();
        prop_assert!(
            same.starts_at.is_none() && same.ends_at.is_none() && same.title.is_none(),
            "an untouched form changed {:?}", same
        );

        let by = |shown: i64, minutes: Option<i64>| shown + minutes.unwrap_or(0) * 60_000;
        let (from, to, patch) = match edit {
            Edit::Form(s, e) => {
                let (from, to) = (by(form.starts_at_ms, s), by(form.ends_at_ms, e));
                let picked = BlockForm { starts_at_ms: from, ends_at_ms: to, ..form.clone() };
                let patch = series_patch(&event, &anchor, &picked, &clock.0);
                if to <= from && (from, to) != (form.starts_at_ms, form.ends_at_ms) {
                    prop_assert_eq!(patch.unwrap_err(), EditorError::EndNotAfterStart);
                    return Ok(());
                }
                (from, Some(to), patch.unwrap())
            }
            // The command line edits the series from its first event.
            Edit::MoveWhole(s) => {
                let from = by(form.starts_at_ms, Some(s));
                (from, None, moved_block_patch(&event, from, None, &clock.0).unwrap())
            }
        };
        let (anchor, days) = match edit {
            Edit::MoveWhole(_) => (event.clone(), 0),
            Edit::Form(..) => (anchor, days),
        };
        let next = patched(&anchor, &patch);

        // Every other event.
        let (was, now) = (event_of(&anchor, 1), event_of(&next, 1));
        prop_assert!(now.1 > now.0, "{:?}", now);
        let moved = now.0.duration_since(was.0);
        prop_assert_eq!(moved, clock.asked(start, from), "the start");
        let length = |(s, e): (DateTime, DateTime)| e.duration_since(s);
        let grown = length(now) - length(was);
        let Some(to) = to else {
            prop_assert!(grown.is_zero(), "a kept length is kept as clock times");
            return Ok(());
        };
        // The end by its own distance, or where that cannot be said on a
        // clock, by as much as the edit changed how long the event lasts.
        let asked = clock.asked(end, to);
        let longer = SignedDuration::from_millis(
            (to - from) - (form.ends_at_ms - form.starts_at_ms),
        );
        let by_distance = !clock.repeats(to) && length(was) + asked > moved;
        let cut_to_nothing = length(was) + longer <= SignedDuration::ZERO;
        if by_distance {
            prop_assert_eq!(now.1.duration_since(was.1), asked, "the end");
        } else if !cut_to_nothing {
            prop_assert_eq!(grown, longer, "the length");
        }

        // The edited event shows what was picked, but for the two times a
        // series cannot say: one in the second pass of a repeated hour, which
        // reads as the first, and one moved later from a skipped time.
        let shows = event_of(&next, days);
        let later_from_skipped = clock.skips(start) && from > form.starts_at_ms;
        if !clock.repeats(from) && !later_from_skipped {
            prop_assert_eq!(clock.at(shows.0), from, "the start shown");
        }
        let later_from_skipped = clock.skips(end) && to > form.ends_at_ms;
        if by_distance && !later_from_skipped {
            prop_assert_eq!(clock.at(shows.1), to, "the end shown");
        }
    }
}
