//! One rule for every edit that reaches more than one event of a series
//! (#1544, #1576), over generated edits on the nights a clock changes and on
//! ordinary ones: every other event gets the clock time that was picked, the
//! edited one shows it, and saving an untouched form changes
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

    /// Whether the moment is in the second pass of a repeated hour, which no
    /// clock time says.
    fn repeats(&self, at: i64) -> bool {
        self.at(self.read(at)) != at
    }

    /// How far the form moved a bound stored as `stored` by picking `at`: to
    /// the clock time picked, or nowhere where that is what it showed.
    fn asked(&self, stored: DateTime, at: i64) -> SignedDuration {
        if at == self.at(stored) {
            SignedDuration::ZERO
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

const NY: &str = "America/New_York";

fn ms(s: &str) -> i64 {
    s.parse::<jiff::Timestamp>().unwrap().as_millisecond()
}

/// A changed kind writes both bounds again, and one that was not picked keeps
/// the clock time it stores, not the one a skipped hour shows (#1576).
#[test]
fn a_changed_kind_keeps_a_skipped_time_that_was_not_picked() {
    let tz = reader_zone(NY).unwrap();
    let on = |s: &str| SunriseTime::floating(s.parse().unwrap());
    let zoned = |s: &str| SunriseTime::zoned(s.parse().unwrap(), NY);
    let event = series(on("2026-03-08T02:15"), on("2026-03-08T02:45"));
    let mut form = block_form(&event, &tz);
    form.kind = TimeKind::Zoned;
    let patch = series_patch(&event, &event, &form, &tz).unwrap();
    assert_eq!(patch.starts_at, Some(zoned("2026-03-08T02:15")));
    assert_eq!(patch.ends_at, Some(zoned("2026-03-08T02:45")));
    form.ends_at_ms = ms("2026-03-08T08:00Z");
    let patch = series_patch(&event, &event, &form, &tz).unwrap();
    assert_eq!(patch.starts_at, Some(zoned("2026-03-08T02:15")));
    assert_eq!(patch.ends_at, Some(zoned("2026-03-08T04:00")));
}

/// What the person is told before an edit is sent to more than the one event:
/// the times every event gets, wherever those are not the ones on screen
/// (#1576).
#[test]
fn times_that_are_not_the_ones_on_screen_are_told_first() {
    let tz = reader_zone(NY).unwrap();
    // The event as stored, the bounds picked (`None` for an end a drag kept),
    // and the times told.
    let cases = [
        // Both picked, from the skipped hour and on an ordinary night.
        (
            ("2026-03-08T02:15", "2026-03-08T02:45"),
            ("2026-03-08T14:00Z", Some("2026-03-08T14:30Z")),
            None,
        ),
        (
            ("2026-07-08T09:00", "2026-07-08T10:00"),
            ("2026-07-08T14:00Z", None),
            None,
        ),
        // Nothing picked.
        (
            ("2026-03-08T02:15", "2026-03-08T02:45"),
            ("2026-03-08T07:15Z", Some("2026-03-08T07:45Z")),
            None,
        ),
        // Only the end: the start is shown at 03:15 and stays at 02:15.
        (
            ("2026-03-08T02:15", "2026-03-08T02:45"),
            ("2026-03-08T07:15Z", Some("2026-03-08T07:50Z")),
            Some(("2026-03-08T02:15", "2026-03-08T03:50")),
        ),
        // An end at 01:30 EST, an hour after the 01:30 every night has.
        (
            ("2026-11-01T00:30", "2026-11-01T01:00"),
            ("2026-11-01T04:30Z", Some("2026-11-01T06:30Z")),
            Some(("2026-11-01T00:30", "2026-11-01T02:30")),
        ),
        // Two hours that night, and one on every other.
        (
            ("2026-11-01T01:00", "2026-11-01T02:00"),
            ("2026-11-01T14:00Z", None),
            Some(("2026-11-01T09:00", "2026-11-01T10:00")),
        ),
    ];
    for (stored, (from, to), told) in cases {
        for zoned in [false, true] {
            let time = |s: &str| {
                let civil = s.parse().unwrap();
                if zoned {
                    SunriseTime::zoned(civil, NY)
                } else {
                    SunriseTime::floating(civil)
                }
            };
            let event = series(time(stored.0), time(stored.1));
            let mut form = block_form(&event, &tz);
            let lasts = form.ends_at_ms - form.starts_at_ms;
            form.starts_at_ms = ms(from);
            form.ends_at_ms = to.map_or(form.starts_at_ms + lasts, ms);
            let want = told.map(|(from, to)| SeriesTimes {
                starts_at: from.parse().unwrap(),
                ends_at: to.parse().unwrap(),
                timezone: None,
            });
            let got = series_times(&event, stored.0, &form, to.is_none(), &tz);
            assert_eq!(got, want, "{stored:?} to {from} {to:?}");
        }
    }
}

/// A series in another zone is told in its own clock, which every event keeps,
/// and nothing is told of an event moved on its own, whose series keeps its
/// distance from it.
#[test]
fn told_times_name_a_zone_that_is_not_the_readers() {
    let tz = reader_zone("Asia/Kolkata").unwrap();
    let on = |s: &str| SunriseTime::zoned(s.parse().unwrap(), NY);
    let mut event = series(on("2026-03-08T02:15"), on("2026-03-08T02:45"));
    let mut form = block_form(&event, &tz);
    form.ends_at_ms = ms("2026-03-08T07:50Z");
    let key = "2026-03-08T02:15";
    let told = series_times(&event, key, &form, false, &tz).unwrap();
    assert_eq!(told.timezone.as_deref(), Some(NY));
    assert_eq!(told.starts_at, date(2026, 3, 8).at(2, 15, 0, 0));

    event.exceptions.insert(
        key.into(),
        sunrise_domain::BlockException {
            starts_at: Some(event.starts_at.clone()),
            ..Default::default()
        },
    );
    assert_eq!(series_times(&event, key, &form, false, &tz), None);
}

/// An end picked in the second pass of a repeated hour that no clock time says,
/// on an event that already ends when the hour does, would change nothing. It is
/// told to a series and refused, never saved in silence (#1601). The first four
/// zones repeat the hour beside midnight, London and New York a later one.
#[test]
fn an_end_that_cannot_be_kept_is_not_dropped_in_silence() {
    // The event as stored, and the end picked in the second pass.
    let cases = [
        (
            "America/Havana",
            "2026-11-01T00:15",
            "2026-11-01T01:00",
            "2026-11-01T05:15Z",
        ),
        (
            "Atlantic/Azores",
            "2026-10-25T00:15",
            "2026-10-25T01:00",
            "2026-10-25T01:15Z",
        ),
        (
            "America/Santiago",
            "2026-04-04T23:15",
            "2026-04-05T00:00",
            "2026-04-05T03:15Z",
        ),
        (
            "Africa/Cairo",
            "2026-10-29T23:15",
            "2026-10-30T00:00",
            "2026-10-29T21:15Z",
        ),
        (
            "Europe/London",
            "2026-10-25T01:40",
            "2026-10-25T02:00",
            "2026-10-25T01:40Z",
        ),
        (
            NY,
            "2026-11-01T01:15",
            "2026-11-01T02:00",
            "2026-11-01T06:15Z",
        ),
        // Cut by less than the hour that repeats, to an end before the start.
        (
            NY,
            "2026-11-01T01:45",
            "2026-11-01T02:00",
            "2026-11-01T06:15Z",
        ),
    ];
    for (zone, from, to, picked) in cases {
        let tz = reader_zone(zone).unwrap();
        for zoned in [false, true] {
            let time = |s: &str| {
                let civil = s.parse().unwrap();
                if zoned {
                    SunriseTime::zoned(civil, zone)
                } else {
                    SunriseTime::floating(civil)
                }
            };
            let event = series(time(from), time(to));
            let (starts, ends) = event_of(&event, -7);
            let anchor = series(time(&starts.to_string()), time(&ends.to_string()));
            let mut form = block_form(&event, &tz);
            form.ends_at_ms = ms(picked);
            let told = series_times(&event, from, &form, false, &tz).unwrap();
            assert_eq!(told.starts_at, from.parse().unwrap(), "{zone}");
            assert_eq!(told.ends_at, to.parse().unwrap(), "{zone}");
            let refused = Some(EditorError::CannotKeepTimes);
            // True of a new name typed with it as well.
            let said = EditorError::CannotKeepTimes.to_string();
            assert!(said.ends_with("so nothing was saved"), "{said}");
            for first in [&event, &anchor] {
                let patch = series_patch(&event, first, &form, &tz);
                assert_eq!(patch.err(), refused, "{zone}");
            }
            assert_eq!(block_patch(&event, &form, &tz).err(), refused, "{zone}");

            // A new name is saved with the times a series was told. One event is
            // told nothing, so its times are still refused.
            form.title = "Renamed".into();
            let patch = series_patch(&event, &event, &form, &tz).unwrap();
            assert_eq!(patch.title, Some(Some("Renamed".into())));
            assert!(patch.starts_at.is_none() && patch.ends_at.is_none());
            assert_eq!(block_patch(&event, &form, &tz).err(), refused, "{zone}");
        }
    }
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
                // Refused only where every event would stay as it is, and that
                // is told first.
                if let Err(e) = patch {
                    prop_assert_eq!(e, EditorError::CannotKeepTimes);
                    let told = series_times(&event, "", &picked, false, &clock.0).unwrap();
                    prop_assert_eq!((told.starts_at, told.ends_at), (start, end));
                    prop_assert!((clock.read(from), clock.read(to)) != (start, end));
                    prop_assert!(clock.repeats(to), "only an end no clock time says");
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
        // The end by its own pick, or where that cannot be said on a clock, by
        // as much as the edit changed how long the event lasts.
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

        // What is not the clock time on screen is told before it is saved.
        let on_screen = (clock.read(from), clock.read(to));
        let told = series_times(&event, "", &BlockForm {
            starts_at_ms: from, ends_at_ms: to, ..form.clone()
        }, false, &clock.0);
        let gets = event_of(&next, days);
        let untouched = (from, to) == (form.starts_at_ms, form.ends_at_ms);
        prop_assert_eq!(
            told.map(|t| (t.starts_at, t.ends_at)),
            (gets != on_screen && !untouched).then_some(gets)
        );

        // The edited event shows what was picked, but for the one time a series
        // cannot say: one in the second pass of a repeated hour, which reads
        // as the first.
        let shows = event_of(&next, days);
        if !clock.repeats(from) {
            prop_assert_eq!(clock.at(shows.0), from, "the start shown");
        }
        if !clock.repeats(to) {
            prop_assert_eq!(clock.at(shows.1), to, "the end shown");
        }
    }
}
