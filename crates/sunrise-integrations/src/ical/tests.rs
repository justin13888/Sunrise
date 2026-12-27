use super::lex::FOLD_AT;
use super::*;

const SAMPLE: &str = "BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
BEGIN:VEVENT\r\n\
UID:ev1@example.com\r\n\
SUMMARY:Coffee with Alice\r\n\
DTSTART:20260301T140000Z\r\n\
DTEND:20260301T150000Z\r\n\
DESCRIPTION:Discuss the launch plan\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

fn wrap(body: &str) -> String {
    format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n{body}END:VCALENDAR\r\n")
}

fn one(body: &str) -> Calendar {
    parse(&wrap(&format!(
        "BEGIN:VEVENT\r\nUID:ev1\r\n{body}END:VEVENT\r\n"
    )))
    .unwrap()
}

#[allow(clippy::unnecessary_wraps)]
fn zoned(y: i16, m: i8, d: i8, h: i8, tz: &str) -> Option<ICalTime> {
    Some(ICalTime::Zoned {
        civil: civil::date(y, m, d).at(h, 0, 0, 0),
        tz: tz.into(),
    })
}

#[test]
fn parse_one_vevent() {
    let cal = parse(SAMPLE).unwrap();
    assert_eq!(cal.events.len(), 1);
    let e = &cal.events[0];
    assert_eq!(e.uid, "ev1@example.com");
    assert_eq!(e.summary.as_deref(), Some("Coffee with Alice"));
    assert!(matches!(e.dtstart, Some(ICalTime::Utc(_))));
    assert!(matches!(e.dtend, Some(ICalTime::Utc(_))));
}

#[test]
fn a_document_with_no_vcalendar_is_refused() {
    assert!(parse("hello, world\r\n").is_err());
}

/// The whole reason [`ICalTime`] exists: four spellings, four meanings.
#[test]
fn the_four_time_kinds_survive_parsing() {
    let cal = one("DTSTART;TZID=America/New_York:20260301T090000\r\n\
DTEND:20260301T150000Z\r\n");
    assert_eq!(
        cal.events[0].dtstart,
        Some(ICalTime::Zoned {
            civil: civil::date(2026, 3, 1).at(9, 0, 0, 0),
            tz: "America/New_York".into(),
        })
    );

    let floating = one("DTSTART:20260301T090000\r\n");
    assert_eq!(
        floating.events[0].dtstart,
        Some(ICalTime::Floating(civil::date(2026, 3, 1).at(9, 0, 0, 0)))
    );

    let all_day = one("DTSTART;VALUE=DATE:20260301\r\n");
    assert_eq!(
        all_day.events[0].dtstart,
        Some(ICalTime::Date(civil::date(2026, 3, 1)))
    );
}

/// A bare 8-digit value is a DATE whether or not `VALUE=DATE` says so;
/// Outlook omits the parameter.
#[test]
fn an_eight_digit_value_reads_as_a_date() {
    let cal = one("DTSTART:20260301\r\n");
    assert_eq!(
        cal.events[0].dtstart,
        Some(ICalTime::Date(civil::date(2026, 3, 1)))
    );
}

/// Issue #190, found by the `ical` fuzz target. `jiff`'s `%Y` accepts a
/// signed year of fewer than four digits and its `%m` then skips the
/// whitespace in front of it, so `-202 0302T100000` used to parse as the
/// year −202 — a year `write` renders as `-2020302T100000`, which reads
/// back as year −2020 and month 30 and is therefore dropped. That is
/// `write(parse(write(x))) != write(x)`, the property the fuzz target
/// asserts. RFC 5545 §3.3.4 has four digits and no sign, so the value is
/// not iCalendar and is refused.
#[test]
fn a_year_outside_the_four_digits_rfc_5545_allows_is_refused() {
    let cal = one("DTSTART:-202 0302T100000\r\n");
    assert_eq!(cal.events[0].dtstart, None);
    assert_eq!(cal.notices.len(), 1);
    assert_eq!(cal.notices[0].code, NoticeCode::BadValue);

    // The four-digit negative year the same input class also reaches.
    let signed = one("DTSTART:-20260301T100000\r\n");
    assert_eq!(signed.events[0].dtstart, None);
    assert_eq!(signed.notices[0].code, NoticeCode::BadValue);
}

/// The fuzz target's property, stated as a test over the input that broke
/// it: one `parse` may normalise, the `write` after it may not move again.
#[test]
fn writing_is_a_fixed_point_over_parsing() {
    let doc = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:ev1\r\n\
DTSTART:-202 0302T100000\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let rendered = write(&parse(doc).unwrap().events);
    let reparsed = parse(&rendered).unwrap();
    assert_eq!(rendered, write(&reparsed.events));
    assert!(reparsed.notices.is_empty(), "{:?}", reparsed.notices);
}

/// Whitespace and separators inside a value are the parser's own business,
/// not `strptime`'s: every one of these reads as a date under `jiff`'s
/// looser directives and none of them is an iCalendar value.
#[test]
fn a_time_value_must_match_the_grammar_exactly() {
    for bad in [
        "+20260301T100000",
        "2026 0301T100000",
        "20260301T10 0000",
        "20260301T100000ZZ",
        "20260301T1000",
        "2026030T100000",
    ] {
        let cal = one(&format!("DTSTART:{bad}\r\n"));
        assert_eq!(cal.events[0].dtstart, None, "{bad} should not parse");
        assert_eq!(cal.notices[0].code, NoticeCode::BadValue, "{bad}");
    }
    for bad in ["-2020302", "2026 301", "202603011"] {
        let cal = one(&format!("DTSTART;VALUE=DATE:{bad}\r\n"));
        assert_eq!(cal.events[0].dtstart, None, "{bad} should not parse");
        assert_eq!(cal.notices[0].code, NoticeCode::BadValue, "{bad}");
    }
}

#[test]
fn an_unknown_tzid_falls_back_to_utc_and_says_so() {
    let cal = one("DTSTART;TZID=Mars/Olympus:20260301T090000\r\n");
    assert!(matches!(cal.events[0].dtstart, Some(ICalTime::Utc(_))));
    assert_eq!(cal.notices.len(), 1);
    assert_eq!(cal.notices[0].code, NoticeCode::UnknownTimezone);
    assert!(cal.notices[0].detail.contains("Mars/Olympus"));
}

/// Each zone that was not understood is named, once for each event it is in.
#[test]
fn an_event_names_each_unknown_zone_once() {
    let event = |uid: &str| {
        format!(
            "BEGIN:VEVENT\r\nUID:{uid}\r\nDTSTART;TZID=Mars/Olympus:20260301T090000\r\n\
DTEND;TZID=Mars/Olympus:20260301T100000\r\nEXDATE;TZID=Pluto/Heart:20260302T090000\r\n\
END:VEVENT\r\n"
        )
    };
    let cal = parse(&wrap(&format!("{}{}", event("a"), event("b")))).unwrap();
    let said: Vec<(&str, bool)> = cal
        .notices
        .iter()
        .map(|n| {
            (
                n.uid.as_deref().unwrap(),
                n.detail.contains("TZID=Mars/Olympus "),
            )
        })
        .collect();
    assert_eq!(said, [("a", true), ("a", false), ("b", true), ("b", false)]);
    assert!(cal.notices[1].detail.contains("TZID=Pluto/Heart "));
}

/// The name is written once and the dates are many, so a notice per date,
/// each with its own copy of the name, held 3,000 bytes for each one in the
/// file (issue #1567).
#[test]
fn many_dates_in_one_unknown_zone_give_one_short_notice() {
    let dates = vec!["20260301T090000"; 6_250].join(",");
    let name = "é".repeat(50_000);
    let cal = one(&format!("EXDATE;TZID={name}:{dates}\r\n"));
    assert_eq!(cal.events[0].exdates.len(), 6_250);
    let held: usize = cal.notices.iter().map(|n| n.detail.len()).sum();
    assert!(held < 1_000, "{held} bytes in {}", cal.notices.len());
    assert_eq!(cal.notices.len(), 1);
    assert_eq!(cal.notices[0].code, NoticeCode::UnknownTimezone);
    assert!(cal.notices[0].detail.contains("TZID=éé"));
}

/// Outlook and Exchange name zones as Windows does, which no IANA
/// database holds; read as UTC, every such meeting landed hours off.
#[test]
fn a_windows_zone_name_is_the_iana_zone_it_stands_for() {
    for (name, iana) in [
        ("W. Europe Standard Time", "Europe/Berlin"),
        ("Eastern Standard Time", "America/New_York"),
        ("india standard time", "Asia/Kolkata"),
    ] {
        let cal = one(&format!("DTSTART;TZID={name}:20260702T090000\r\n"));
        assert_eq!(cal.events[0].dtstart, zoned(2026, 7, 2, 9, iana), "{name}");
        assert!(cal.notices.is_empty(), "{name}: {:?}", cal.notices);
    }
}

/// Lotus, Mozilla and Evolution prefix the IANA name with a registry.
#[test]
fn a_registry_prefixed_zone_name_is_the_iana_zone_it_ends_with() {
    for prefix in [
        "/mozilla.org/20050126_1/",
        "/freeassociation.sourceforge.net/",
    ] {
        for iana in ["Europe/Berlin", "America/Indiana/Knox"] {
            let cal = one(&format!("DTSTART;TZID={prefix}{iana}:20260702T090000\r\n"));
            assert_eq!(cal.events[0].dtstart, zoned(2026, 7, 2, 9, iana));
            assert!(cal.notices.is_empty(), "{:?}", cal.notices);
        }
    }
}

/// Outlook's shape of a zone nobody else knows: rules from 1601, with the
/// name escaped in the definition and quoted in the parameter. The
/// definition may follow the events that use it.
#[test]
fn a_zone_the_file_defines_is_read_by_its_own_rules() {
    const ZONE: &str = "BEGIN:VTIMEZONE\r\n\
TZID:(UTC-05:00) Eastern Time\\, office\r\n\
BEGIN:STANDARD\r\nDTSTART:16010101T020000\r\nTZOFFSETFROM:-0400\r\nTZOFFSETTO:-0500\r\n\
RRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=1SU;BYMONTH=11\r\nEND:STANDARD\r\n\
BEGIN:DAYLIGHT\r\nDTSTART:16010101T020000\r\nTZOFFSETFROM:-0500\r\nTZOFFSETTO:-0400\r\n\
RRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=2SU;BYMONTH=3\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n";
    const EVENT: &str = "BEGIN:VEVENT\r\nUID:ev1\r\n\
DTSTART;TZID=\"(UTC-05:00) Eastern Time, office\":20260702T090000\r\nEND:VEVENT\r\n";
    for body in [format!("{ZONE}{EVENT}"), format!("{EVENT}{ZONE}")] {
        let cal = parse(&wrap(&body)).unwrap();
        // New York's clock, in summer and in winter, and so a recurring
        // event keeps its wall-clock time across the change.
        assert_eq!(
            cal.events[0].dtstart,
            zoned(2026, 7, 2, 9, "America/New_York")
        );
        assert!(cal.notices.is_empty(), "{:?}", cal.notices);
    }
}

/// A definition that cannot be trusted says no more than a missing one: the
/// same time, and the same notice.
#[test]
fn a_zone_defined_by_an_impossible_month_reads_as_an_undefined_one() {
    let event = "BEGIN:VEVENT\r\nUID:ev1\r\nDTSTART;TZID=Here:20260702T090000\r\nEND:VEVENT\r\n";
    let zone = "BEGIN:VTIMEZONE\r\nTZID:Here\r\nBEGIN:DAYLIGHT\r\nDTSTART:19810329T020000\r\n\
TZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\nRRULE:FREQ=YEARLY;BYMONTH=13;BYDAY=-1SU\r\n\
END:DAYLIGHT\r\nEND:VTIMEZONE\r\n";
    let undefined = parse(&wrap(event)).unwrap();
    assert_eq!(undefined.notices[0].code, NoticeCode::UnknownTimezone);
    let refused = parse(&wrap(&format!("{zone}{event}"))).unwrap();
    assert_eq!(refused.notices, undefined.notices);
    // True of both: the first file does define the zone.
    assert!(!refused.notices[0].detail.contains("does not define"));
    assert_eq!(refused.events[0].dtstart, undefined.events[0].dtstart);
}

/// Rules no known zone follows still give the right moment. What is lost
/// is the zone, and that is said.
#[test]
fn a_zone_with_rules_of_its_own_gives_the_moment_and_says_the_zone_is_lost() {
    let zone = "BEGIN:VTIMEZONE\r\nTZID:Moon Base\r\nBEGIN:STANDARD\r\n\
DTSTART:20200101T000000\r\nTZOFFSETFROM:+0000\r\nTZOFFSETTO:+0317\r\n\
END:STANDARD\r\nEND:VTIMEZONE\r\n";
    let cal = parse(&wrap(&format!(
        "{zone}BEGIN:VEVENT\r\nUID:ev1\r\nDTSTART;TZID=Moon Base:20260702T090000\r\n\
END:VEVENT\r\n"
    )))
    .unwrap();
    assert_eq!(
        cal.events[0].dtstart,
        Some(ICalTime::Utc("2026-07-02T05:43:00Z".parse().unwrap()))
    );
    assert_eq!(cal.notices.len(), 1, "{:?}", cal.notices);
    assert_eq!(cal.notices[0].code, NoticeCode::UnknownTimezone);
    assert!(cal.notices[0].detail.contains("Moon Base"));
}

/// A file that names one zone and defines another is read in the one it names,
/// and the contradiction is said.
#[test]
fn a_definition_that_contradicts_the_name_is_reported_and_the_name_kept() {
    let zone = "BEGIN:VTIMEZONE\r\nTZID:Eastern Standard Time\r\nBEGIN:STANDARD\r\n\
DTSTART:16010101T000000\r\nTZOFFSETFROM:+0900\r\nTZOFFSETTO:+0900\r\n\
END:STANDARD\r\nEND:VTIMEZONE\r\n";
    let cal = parse(&wrap(&format!(
        "{zone}BEGIN:VEVENT\r\nUID:ev1\r\n\
DTSTART;TZID=Eastern Standard Time:20260702T090000\r\nEND:VEVENT\r\n"
    )))
    .unwrap();
    assert_eq!(
        cal.events[0].dtstart,
        zoned(2026, 7, 2, 9, "America/New_York")
    );
    assert_eq!(cal.notices.len(), 1, "{:?}", cal.notices);
    let notice = &cal.notices[0];
    assert_eq!(notice.code, NoticeCode::ConflictingTimezone);
    assert_eq!(notice.uid.as_deref(), Some("ev1"));
    assert!(
        notice.detail.contains("Eastern Standard Time"),
        "{notice:?}"
    );
    assert!(notice.detail.contains("America/New_York"), "{notice:?}");
}

#[test]
fn a_document_over_the_size_limit_is_refused_before_it_is_read() {
    let fits = format!("{SAMPLE}{}", " ".repeat(MAX_DOCUMENT_BYTES - SAMPLE.len()));
    assert_eq!(parse(&fits).unwrap().events.len(), 1);
    let err = parse(&format!("{fits} ")).unwrap_err();
    assert!(matches!(err, IntegrationError::TooLarge { .. }), "{err}");
}

#[test]
fn unmodelled_components_are_reported_not_dropped_in_silence() {
    let cal = parse(&wrap(
        "BEGIN:VTODO\r\nUID:t1\r\nSUMMARY:Buy milk\r\nEND:VTODO\r\n\
BEGIN:VEVENT\r\nUID:ev1\r\nDTSTART:20260301T090000Z\r\n\
BEGIN:VALARM\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT\r\n",
    ))
    .unwrap();
    // The event around the alarm still parses.
    assert_eq!(cal.events.len(), 1);
    assert_eq!(cal.events[0].uid, "ev1");
    let reported: Vec<&str> = cal
        .notices
        .iter()
        .filter(|n| n.code == NoticeCode::UnsupportedComponent)
        .map(|n| n.detail.as_str())
        .collect();
    assert_eq!(reported.len(), 2, "{reported:?}");
    assert!(reported.iter().any(|d| d.starts_with("VTODO")));
    assert!(reported.iter().any(|d| d.starts_with("VALARM")));
}

/// A VTIMEZONE's own DTSTART must not be mistaken for the event's.
#[test]
fn properties_inside_an_unread_component_are_not_harvested() {
    let cal = parse(&wrap(
        "BEGIN:VTIMEZONE\r\nTZID=X\r\nBEGIN:DAYLIGHT\r\nDTSTART:19700308T020000\r\n\
END:DAYLIGHT\r\nEND:VTIMEZONE\r\n\
BEGIN:VEVENT\r\nUID:ev1\r\nDTSTART:20260301T090000Z\r\nEND:VEVENT\r\n",
    ))
    .unwrap();
    assert_eq!(cal.events.len(), 1);
    assert!(matches!(cal.events[0].dtstart, Some(ICalTime::Utc(_))));
}

#[test]
fn user_content_we_cannot_hold_is_reported() {
    let cal = one("ATTACH:https://example.com/agenda.pdf\r\nCATEGORIES:work\r\n");
    let unmapped: Vec<&str> = cal
        .notices
        .iter()
        .filter(|n| n.code == NoticeCode::UnmappedProperty)
        .map(|n| n.detail.as_str())
        .collect();
    assert_eq!(unmapped.len(), 2, "{unmapped:?}");
    assert!(unmapped.iter().any(|d| d.starts_with("ATTACH")));
    assert!(unmapped.iter().any(|d| d.starts_with("CATEGORIES")));
}

#[test]
fn bookkeeping_properties_are_dropped_without_noise() {
    let cal = one("DTSTAMP:20260228T090000Z\r\nSEQUENCE:3\r\nTRANSP:OPAQUE\r\n");
    assert!(cal.notices.is_empty(), "{:?}", cal.notices);
}

#[test]
fn an_event_with_no_uid_is_skipped_and_reported() {
    let cal = parse(&wrap("BEGIN:VEVENT\r\nSUMMARY:Anonymous\r\nEND:VEVENT\r\n")).unwrap();
    assert!(cal.events.is_empty());
    assert_eq!(cal.notices[0].code, NoticeCode::Skipped);
}

#[test]
fn round_trip() {
    let cal = parse(SAMPLE).unwrap();
    let written = write(&cal.events);
    let again = parse(&written).unwrap();
    assert_eq!(cal.events, again.events);
}

/// The kinds have to survive the write too, or an export would flatten
/// what the import took care to keep.
#[test]
fn every_time_kind_round_trips_through_write() {
    let events = vec![ICalEvent {
        dtstart: Some(ICalTime::Zoned {
            civil: civil::date(2026, 3, 1).at(9, 0, 0, 0),
            tz: "America/New_York".into(),
        }),
        dtend: Some(ICalTime::Date(civil::date(2026, 3, 2))),
        ..ICalEvent::new("ev1")
    }];
    let back = parse(&write(&events)).unwrap();
    assert_eq!(back.events, events);

    let floating = vec![ICalEvent {
        dtstart: Some(ICalTime::Floating(civil::date(2026, 3, 1).at(9, 0, 0, 0))),
        dtend: Some(ICalTime::Utc(Timestamp::UNIX_EPOCH)),
        ..ICalEvent::new("ev2")
    }];
    assert_eq!(parse(&write(&floating)).unwrap().events, floating);
}

/// Every value of every `EXDATE` line, each in its own time form, and a
/// `RECURRENCE-ID` like a `DTSTART`.
#[test]
fn exdates_and_a_recurrence_id_are_read() {
    let cal = one("RRULE:FREQ=DAILY\r\n\
EXDATE;TZID=Europe/Berlin:20260302T090000,20260303T090000\r\n\
EXDATE:20260304T080000Z\r\n\
RECURRENCE-ID;VALUE=DATE:20260305\r\n");
    assert!(cal.notices.is_empty(), "{:?}", cal.notices);
    let berlin = |d: i8| ICalTime::Zoned {
        civil: civil::date(2026, 3, d).at(9, 0, 0, 0),
        tz: "Europe/Berlin".into(),
    };
    let ev = &cal.events[0];
    assert_eq!(ev.exdates.len(), 3);
    assert_eq!(ev.exdates[..2], [berlin(2), berlin(3)]);
    assert!(matches!(ev.exdates[2], ICalTime::Utc(_)));
    assert_eq!(
        ev.recurrence_id,
        Some(ICalTime::Date(civil::date(2026, 3, 5)))
    );

    // And back, unchanged.
    assert_eq!(parse(&write(&cal.events)).unwrap().events, cal.events);
}

#[test]
fn a_recurrence_id_range_is_reported() {
    let cal = one("RECURRENCE-ID;RANGE=THISANDFUTURE:20260305T090000Z\r\n");
    assert!(cal.events[0].recurrence_id.is_some());
    assert_eq!(cal.notices.len(), 1);
    assert!(cal.notices[0].detail.contains("RANGE"), "{:?}", cal.notices);
}

#[test]
fn a_bad_exdate_value_is_reported_and_the_rest_kept() {
    let cal = one("EXDATE:20260302T090000Z,nonsense\r\n");
    assert_eq!(cal.events[0].exdates.len(), 1);
    assert_eq!(cal.notices[0].code, NoticeCode::BadValue);
}

#[test]
fn handles_line_continuation() {
    let cal = one("SUMMARY:long\r\n  text continued\r\n");
    assert_eq!(
        cal.events[0].summary.as_deref(),
        Some("long text continued")
    );
}

#[test]
fn long_lines_are_folded_and_unfold_back() {
    let long = "x".repeat(300);
    let events = vec![ICalEvent {
        summary: Some(long.clone()),
        ..ICalEvent::new("ev1")
    }];
    let doc = write(&events);
    assert!(
        doc.lines().all(|l| l.trim_end().len() <= FOLD_AT),
        "every written line must respect the 75-octet limit"
    );
    assert_eq!(
        parse(&doc).unwrap().events[0].summary.as_deref(),
        Some(&long[..])
    );
}

/// Folding counts octets, and must never cut a character in half.
#[test]
fn folding_never_splits_a_multibyte_character() {
    let long = "é".repeat(200);
    let events = vec![ICalEvent {
        summary: Some(long.clone()),
        ..ICalEvent::new("ev1")
    }];
    let doc = write(&events);
    assert!(doc.lines().all(|l| l.trim_end().len() <= FOLD_AT));
    assert_eq!(
        parse(&doc).unwrap().events[0].summary.as_deref(),
        Some(&long[..])
    );
}

#[test]
fn escaping_round_trips_every_special_character() {
    let text = "Hello, world; a\\b\nsecond line";
    let events = vec![ICalEvent {
        summary: Some(text.to_string()),
        description: Some(text.to_string()),
        ..ICalEvent::new("ev1")
    }];
    let back = parse(&write(&events)).unwrap();
    assert_eq!(back.events[0].summary.as_deref(), Some(text));
    assert_eq!(back.events[0].description.as_deref(), Some(text));
}

#[test]
fn lf_only_input_parses() {
    let lf = SAMPLE.replace("\r\n", "\n");
    assert_eq!(parse(&lf).unwrap().events.len(), 1);
}

#[test]
fn a_leading_byte_order_mark_is_passed_over() {
    let marked = format!("\u{feff}{SAMPLE}");
    assert_eq!(parse(&marked).unwrap().events.len(), 1);
}
