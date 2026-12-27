use super::super::fixtures::{berlin, block_from, event, standup, stream, utc, utc_instant};
use super::super::{block_to_events, event_to_block, group_events, to_sunrise};
use super::*;
use jiff::civil;
use sunrise_domain::{imported_block_id, Block};

/// The issue's case: one recurring block, its rule, an `EXDATE` as a
/// cancelled occurrence and an override as the fields it changes.
#[test]
fn a_recurring_event_maps_onto_one_series_with_its_exceptions() {
    let ev = ICalEvent {
        // One in the anchor's zone, one in UTC: 08:00Z is 09:00 Berlin.
        exdates: vec![berlin(9, 9), utc(2026, 3, 16, 8)],
        ..standup()
    };
    let moved = ICalEvent {
        recurrence_id: Some(berlin(23, 9)),
        summary: Some("Standup (long)".into()),
        dtstart: Some(berlin(23, 10)),
        dtend: Some(berlin(23, 11)),
        location: Some("Room 9".into()),
        ..ICalEvent::new("standup@example.com")
    };
    let m = event_to_block(&ev, &[&moved], Some(stream())).expect("mapped");
    assert!(m.notices.is_empty(), "{:?}", m.notices);
    let rule = m.fields.rrule.as_ref().expect("a rule");
    assert_eq!(rule.to_rfc5545().split(';').next(), Some("FREQ=WEEKLY"));
    // `UNTIL=20260330T080000Z` is 10:00 in Berlin (CEST), held as the
    // wall clock it falls on in the anchor's zone.
    assert_eq!(
        rule.until,
        Some(SunriseTime::floating(
            civil::date(2026, 3, 30).at(10, 0, 0, 0)
        ))
    );
    assert!(
        rrule_value(rule, &m.draft.starts_at).ends_with(";UNTIL=20260330T080000Z"),
        "exports as the UTC instant it was"
    );

    let x = &m.fields.exceptions;
    assert_eq!(
        x.keys().map(String::as_str).collect::<Vec<_>>(),
        ["2026-03-09T09:00", "2026-03-16T09:00", "2026-03-23T09:00"]
    );
    assert!(x["2026-03-09T09:00"].cancelled);
    assert!(x["2026-03-16T09:00"].cancelled);
    let o = &x["2026-03-23T09:00"];
    assert!(!o.cancelled);
    assert_eq!(o.starts_at, Some(to_sunrise(&berlin(23, 10))));
    assert_eq!(o.ends_at, Some(to_sunrise(&berlin(23, 11))));
    assert_eq!(o.title.as_deref(), Some("Standup (long)"));
    assert_eq!(o.location.as_deref(), Some("Room 9"));

    let block = Block {
        id: imported_block_id("ics", &m.uid),
        ..block_from(&m, imported_block_id("ics", &m.uid))
    };
    block.validate_invariants(&TimeZone::UTC).expect("valid");
    let series = block.series().expect("a series");
    let window = (utc_instant(2026, 3, 1), utc_instant(2026, 4, 1));
    let keys: Vec<String> = sunrise_domain::expand_block(&series, window, &TimeZone::UTC)
        .unwrap()
        .into_iter()
        .map(|o| o.key)
        .collect();
    // 9 and 16 cancelled, 23 moved, 30 the last before UNTIL.
    assert_eq!(
        keys,
        ["2026-03-02T09:00", "2026-03-23T09:00", "2026-03-30T09:00"]
    );
}

/// An override that restates its occurrence changes nothing, so it
/// writes no exception; one at a time the rule never produces is
/// reported and the series kept.
#[test]
fn an_unchanged_override_writes_nothing_and_a_stray_one_is_reported() {
    let same = ICalEvent {
        recurrence_id: Some(berlin(9, 9)),
        summary: Some("Standup".into()),
        dtstart: Some(berlin(9, 9)),
        dtend: Some(ICalTime::Zoned {
            civil: civil::date(2026, 3, 9).at(9, 30, 0, 0),
            tz: "Europe/Berlin".into(),
        }),
        ..ICalEvent::new("standup@example.com")
    };
    let stray = ICalEvent {
        recurrence_id: Some(berlin(10, 9)),
        ..same.clone()
    };
    let m = event_to_block(&standup(), &[&same, &stray], Some(stream())).expect("mapped");
    assert!(m.fields.exceptions.is_empty(), "{:?}", m.fields.exceptions);
    assert!(m.fields.rrule.is_some());
    assert_eq!(m.notices.len(), 1, "{:?}", m.notices);
    assert_eq!(m.notices[0].code, NoticeCode::Skipped);
    assert!(m.notices[0].detail.contains("names no occurrence"));
}

/// A `STATUS:CANCELLED` override cancels its occurrence, as an `EXDATE`
/// does, whatever else it states; parsed from the file, so the parser's
/// reading of `STATUS` is reached too.
#[test]
fn a_cancelled_override_is_a_cancelled_exception() {
    let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:standup@example.com\r\n\
               DTSTART;TZID=Europe/Berlin:20260302T090000\r\n\
               DTEND;TZID=Europe/Berlin:20260302T093000\r\n\
               RRULE:FREQ=WEEKLY;BYDAY=MO;UNTIL=20260330T080000Z\r\n\
               SUMMARY:Standup\r\nEND:VEVENT\r\n\
               BEGIN:VEVENT\r\nUID:standup@example.com\r\n\
               RECURRENCE-ID;TZID=Europe/Berlin:20260309T090000\r\n\
               DTSTART;TZID=Europe/Berlin:20260309T100000\r\n\
               DTEND;TZID=Europe/Berlin:20260309T110000\r\n\
               SUMMARY:Standup\r\nSTATUS:CANCELLED\r\nEND:VEVENT\r\n\
               END:VCALENDAR\r\n";
    let cal = crate::ical::parse(ics).expect("parses");
    assert!(cal.notices.is_empty(), "{:?}", cal.notices);
    let groups = group_events(&cal.events);
    assert_eq!(groups.len(), 1);
    let m = event_to_block(groups[0].event, &groups[0].overrides, Some(stream())).expect("mapped");
    assert!(m.notices.is_empty(), "{:?}", m.notices);
    assert_eq!(
        m.fields.exceptions,
        BTreeMap::from([("2026-03-09T09:00".to_owned(), BlockException::cancelled())])
    );
}

/// A cancelled override with no recurring event of its UID is imported
/// as the single event it is, and the notice says it was cancelled.
#[test]
fn a_cancelled_orphan_override_is_reported_as_cancelled() {
    let orphan = ICalEvent {
        recurrence_id: Some(berlin(9, 9)),
        dtstart: Some(berlin(9, 9)),
        dtend: Some(berlin(9, 10)),
        cancelled: true,
        ..ICalEvent::new("lone@example.com")
    };
    let m = event_to_block(&orphan, &[], Some(stream())).expect("mapped");
    assert_eq!(m.notices.len(), 1, "{:?}", m.notices);
    assert!(
        m.notices[0].detail.contains("STATUS:CANCELLED"),
        "{:?}",
        m.notices
    );
}

/// A `BY*` value said twice is kept once, in the order first said.
#[test]
fn a_repeated_value_of_a_rule_is_kept_once() {
    let rule = parse_rrule(
        "FREQ=MONTHLY;BYDAY=WE,MO,WE,MO;BYMONTHDAY=2,1,2;BYMONTH=3,1,3;BYSETPOS=-1,1,-1",
    );
    assert_eq!(
        rule.expect("a rule").to_rfc5545(),
        "FREQ=MONTHLY;BYDAY=WE,MO;BYMONTHDAY=2,1;BYMONTH=3,1;BYSETPOS=-1,1"
    );
}

/// A daily series from 1 January `year`, without the dates in `exdates`.
fn daily_from(year: i16, exdates: &[civil::Date]) -> crate::ical_map::MappedEvent {
    let at = |d: civil::Date, h| ICalTime::Floating(d.at(h, 0, 0, 0));
    let first = civil::date(year, 1, 1);
    let ev = ICalEvent {
        dtstart: Some(at(first, 9)),
        dtend: Some(at(first, 10)),
        rrule: Some("FREQ=DAILY".into()),
        exdates: exdates.iter().map(|d| at(*d, 9)).collect(),
        ..event()
    };
    event_to_block(&ev, &[], Some(stream())).expect("mapped")
}

/// No expansion of a daily rule reaches past 100,000 days, 273 years, so
/// an `EXDATE` there cancels nothing. It is reported, and does not take
/// the ones beside it with it.
#[test]
fn an_exdate_past_every_expansion_is_reported_and_the_others_kept() {
    let near = civil::date(2026, 1, 3);
    let last = civil::date(2299, 10, 16);
    assert_eq!(
        civil::date(2026, 1, 1).duration_until(last).as_hours() / 24,
        99_999
    );
    let m = daily_from(2026, &[near, last, last.tomorrow().unwrap()]);
    assert_eq!(
        m.fields.exceptions.keys().collect::<Vec<_>>(),
        ["2026-01-03T09:00", "2299-10-16T09:00"]
    );
    assert_eq!(m.notices.len(), 1, "{:?}", m.notices);
    assert!(
        m.notices[0].detail.contains("EXDATE:22991017T090000"),
        "{:?}",
        m.notices
    );
}

/// The end of the calendar is as good a date as any: a name there, or a
/// series that starts near it, leaves the others standing.
#[test]
fn an_exdate_at_the_end_of_the_calendar_leaves_the_others_standing() {
    let near = civil::date(2026, 1, 3);
    let m = daily_from(2026, &[near, civil::date(9999, 12, 30)]);
    assert_eq!(
        m.fields.exceptions.keys().collect::<Vec<_>>(),
        ["2026-01-03T09:00"]
    );
    let m = daily_from(9990, &[civil::date(9990, 1, 3), civil::date(9999, 12, 30)]);
    assert_eq!(m.fields.exceptions.len(), 2, "{:?}", m.notices);
    assert!(m.notices.is_empty(), "{:?}", m.notices);
}

/// A UTC start is wall clock in `UTC`, which names the same instants.
#[test]
fn a_utc_recurring_event_is_anchored_in_utc() {
    let ev = ICalEvent {
        rrule: Some("FREQ=DAILY;COUNT=3".into()),
        exdates: vec![utc(2026, 3, 2, 14)],
        ..event()
    };
    let m = event_to_block(&ev, &[], Some(stream())).expect("mapped");
    assert!(m.notices.is_empty(), "{:?}", m.notices);
    assert_eq!(
        m.draft.starts_at,
        SunriseTime::zoned(civil::date(2026, 3, 1).at(14, 0, 0, 0), "UTC")
    );
    assert_eq!(
        m.draft.starts_at.resolve_in(&TimeZone::UTC),
        to_sunrise(&utc(2026, 3, 1, 14)).resolve_in(&TimeZone::UTC)
    );
    assert!(m.fields.exceptions["2026-03-02T14:00"].cancelled);
}

/// Beside a floating anchor an `UNTIL` stays wall clock: a floating one
/// as written and exported so, a zoned one at its own wall clock, a UTC
/// one at its UTC wall clock.
#[test]
fn until_beside_a_floating_anchor_is_wall_clock() {
    let at = |d: i8, h: i8| civil::date(2026, 3, d).at(h, 0, 0, 0);
    for (until, want) in [
        ("UNTIL=20260310T090000", at(10, 9)),
        ("UNTIL=20260310T090000Z", at(10, 9)),
    ] {
        let ev = ICalEvent {
            dtstart: Some(ICalTime::Floating(at(2, 9))),
            dtend: Some(ICalTime::Floating(at(2, 10))),
            rrule: Some(format!("FREQ=DAILY;{until}")),
            ..event()
        };
        let m = event_to_block(&ev, &[], Some(stream())).expect("mapped");
        assert!(m.notices.is_empty(), "{:?}", m.notices);
        let rule = m.fields.rrule.as_ref().expect("a rule");
        assert_eq!(rule.until, Some(SunriseTime::floating(want)), "{until}");
        assert!(
            rrule_value(rule, &m.draft.starts_at).ends_with(";UNTIL=20260310T090000"),
            "{until}"
        );
    }
    assert_eq!(
        civil_until(to_sunrise(&berlin(10, 9)), &SunriseTime::floating(at(2, 9))),
        SunriseTime::floating(at(10, 9))
    );
}

/// What a Block cannot recur is reported, and the event imports as its
/// first occurrence: a rule outside the engine subset, and a whole-day
/// event. Its `EXDATE`s and overrides go with the rule.
#[test]
fn a_rule_a_block_cannot_hold_imports_the_first_occurrence_and_says_so() {
    for (ev, why) in [
        (
            ICalEvent {
                rrule: Some("FREQ=HOURLY".into()),
                ..standup()
            },
            "outside the rules",
        ),
        (
            ICalEvent {
                rrule: Some("FREQ=YEARLY;BYWEEKNO=20".into()),
                ..standup()
            },
            "BYWEEKNO",
        ),
        (
            ICalEvent {
                rrule: Some(format!("FREQ=WEEKLY;BYDAY=MO{}", ",MO".repeat(200))),
                ..standup()
            },
            "longer than any rule",
        ),
        // Sunrise's own frequency for routines (ADR-0082).
        (
            ICalEvent {
                rrule: Some("FREQ=AFTER_COMPLETION;INTERVAL=1;UNIT=day".into()),
                ..standup()
            },
            "after it is done",
        ),
        (
            ICalEvent {
                dtstart: Some(ICalTime::Date(civil::date(2026, 3, 2))),
                dtend: None,
                ..standup()
            },
            "whole-day",
        ),
    ] {
        let ev = ICalEvent {
            exdates: vec![berlin(9, 9)],
            ..ev
        };
        let o = ICalEvent {
            recurrence_id: Some(berlin(16, 9)),
            dtstart: Some(berlin(16, 10)),
            dtend: Some(berlin(16, 11)),
            ..ICalEvent::new("standup@example.com")
        };
        let m = event_to_block(&ev, &[&o], Some(stream())).expect("mapped");
        assert_eq!(m.fields.rrule, None);
        assert!(m.fields.exceptions.is_empty());
        let details: Vec<&str> = m.notices.iter().map(|n| n.detail.as_str()).collect();
        assert_eq!(details.len(), 3, "{details:?}");
        assert!(
            details[0].starts_with("RRULE") && details[0].contains(why),
            "{details:?}"
        );
        assert!(details[1].starts_with("EXDATE"), "{details:?}");
        assert!(details[2].contains("override"), "{details:?}");
    }
}

/// An override whose UID has no recurring event in the file is the
/// event; a second one of the same UID joins it, and is reported.
#[test]
fn overrides_group_under_the_event_of_their_uid() {
    let master = standup();
    let o1 = ICalEvent {
        recurrence_id: Some(berlin(9, 9)),
        ..ICalEvent::new("standup@example.com")
    };
    let orphan = ICalEvent {
        recurrence_id: Some(berlin(9, 9)),
        dtstart: Some(berlin(9, 9)),
        dtend: Some(berlin(9, 10)),
        ..ICalEvent::new("lone@example.com")
    };
    let orphan2 = ICalEvent {
        recurrence_id: Some(berlin(16, 9)),
        ..orphan.clone()
    };
    // The override comes before its event in the file.
    let events = [o1.clone(), orphan.clone(), master.clone(), orphan2.clone()];
    let groups = group_events(&events);
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].event, &orphan);
    assert_eq!(groups[0].overrides, [&orphan2]);
    assert_eq!(groups[1].event, &master);
    assert_eq!(groups[1].overrides, [&o1]);

    let m = event_to_block(groups[0].event, &groups[0].overrides, Some(stream())).expect("mapped");
    assert_eq!(m.fields.rrule, None);
    assert_eq!(m.notices.len(), 2, "{:?}", m.notices);
    assert!(m.notices[0].detail.contains("no recurring event"));
    assert_eq!(m.notices[1].code, NoticeCode::Skipped);
}

/// Export writes the series back: the rule, an `EXDATE` per cancelled
/// occurrence and an override per changed one, which import reads back
/// onto the same series.
#[test]
fn a_recurring_block_exports_and_re_imports_as_the_same_series() {
    let ev = ICalEvent {
        exdates: vec![berlin(9, 9)],
        location: Some("Room 3".into()),
        description: Some("Agenda".into()),
        ..standup()
    };
    let moved = ICalEvent {
        recurrence_id: Some(berlin(23, 9)),
        dtstart: Some(berlin(23, 10)),
        dtend: Some(berlin(23, 11)),
        summary: Some("Standup (moved)".into()),
        ..ICalEvent::new("standup@example.com")
    };
    let m = event_to_block(&ev, &[&moved], Some(stream())).expect("mapped");
    let block = block_from(&m, imported_block_id("ics", &m.uid));

    let events = block_to_events(&block, block.title.as_deref());
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].uid, "standup@example.com");
    assert_eq!(events[0].location.as_deref(), Some("Room 3"));
    assert_eq!(events[0].description.as_deref(), Some("Agenda"));
    assert_eq!(events[0].exdates, [berlin(9, 9)]);
    assert_eq!(
        events[0].rrule.as_deref(),
        Some("FREQ=WEEKLY;BYDAY=MO;UNTIL=20260330T080000Z")
    );
    assert_eq!(events[1].recurrence_id, Some(berlin(23, 9)));
    assert_eq!(events[1].location.as_deref(), Some("Room 3"));

    // Through the text, and back onto the same Block.
    let parsed = crate::ical::parse(&crate::ical::write(&events)).unwrap();
    let groups = group_events(&parsed.events);
    assert_eq!(groups.len(), 1);
    let back =
        event_to_block(groups[0].event, &groups[0].overrides, Some(stream())).expect("mapped");
    assert!(back.notices.is_empty(), "{:?}", back.notices);
    assert_eq!(imported_block_id("ics", &back.uid), block.id);
    assert_eq!(back.draft.starts_at, m.draft.starts_at);
    assert_eq!(back.draft.ends_at, m.draft.ends_at);
    assert_eq!(back.fields, m.fields);
}
