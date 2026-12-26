use super::*;
use jiff::civil::date;

fn zones(body: &str) -> Zones {
    let lines: Vec<String> = format!("BEGIN:VTIMEZONE\nTZID:Here\n{body}END:VTIMEZONE")
        .lines()
        .map(str::to_string)
        .collect();
    Zones::read(&lines)
}

/// The UTC offset, in minutes, `Here` is read at.
fn offset(body: &str, at: DateTime) -> Option<i32> {
    zones(body)
        .defined
        .get("Here")
        .map(|d| d.offset_at(at).seconds() / 60)
}

const EU: &str = "\
BEGIN:DAYLIGHT\nTZOFFSETFROM:+0100\nTZOFFSETTO:+0200\nDTSTART:19810329T020000\n\
RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\nEND:DAYLIGHT\n\
BEGIN:STANDARD\nTZOFFSETFROM:+0200\nTZOFFSETTO:+0100\nDTSTART:19961027T030000\n\
RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\nEND:STANDARD\n";

/// The clocks change on 2026-03-29 and 2026-10-25. A skipped time is read on
/// the old clock and a repeated one as its first pass, as RFC 5545 §3.3.5
/// says and as `jiff` reads a zone it knows.
#[test]
fn each_side_of_a_change_has_its_own_offset() {
    let berlin = TimeZone::get("Europe/Berlin").unwrap();
    for (at, minutes) in [
        (date(2026, 1, 1).at(0, 0, 0, 0), 60),
        (date(2026, 3, 29).at(1, 59, 0, 0), 60),
        (date(2026, 3, 29).at(2, 30, 0, 0), 60),
        (date(2026, 3, 29).at(3, 0, 0, 0), 120),
        (date(2026, 7, 1).at(0, 0, 0, 0), 120),
        (date(2026, 10, 25).at(2, 30, 0, 0), 120),
        (date(2026, 10, 25).at(3, 0, 0, 0), 60),
    ] {
        assert_eq!(offset(EU, at), Some(minutes), "{at}");
        let here = zones(EU).defined["Here"].offset_at(at).to_timestamp(at);
        assert_eq!(
            here.unwrap(),
            berlin.to_timestamp(at).unwrap(),
            "{at}: the moment a known zone gives"
        );
    }
}

/// A history: the rule of 1987 ended in 2006 and another took over, and one
/// year was set by hand. Before the first onset, the offset it replaced.
#[test]
fn an_ended_rule_and_a_listed_onset_hold_only_while_they_did() {
    let body = "\
BEGIN:DAYLIGHT\nTZOFFSETFROM:-0500\nTZOFFSETTO:-0400\nDTSTART:19870405T020000\n\
RRULE:FREQ=YEARLY;BYMONTH=4;BYDAY=1SU;UNTIL=20060402T070000Z\nEND:DAYLIGHT\n\
BEGIN:DAYLIGHT\nTZOFFSETFROM:-0500\nTZOFFSETTO:-0400\nDTSTART:20070311T020000\n\
RRULE:FREQ=YEARLY;BYMONTH=3;BYMONTHDAY=8,9,10,11,12,13,14;BYDAY=SU\nEND:DAYLIGHT\n\
BEGIN:STANDARD\nTZOFFSETFROM:-0400\nTZOFFSETTO:-0500\nDTSTART:19871025T020000\n\
RDATE:19881030T020000,20061029T020000\nEND:STANDARD\n\
BEGIN:STANDARD\nTZOFFSETFROM:-0400\nTZOFFSETTO:-0500\nDTSTART:20071104T020000\n\
RRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=1SU\nEND:STANDARD\n";
    for (at, minutes) in [
        (date(1980, 7, 1).at(0, 0, 0, 0), -300),
        (date(1988, 5, 1).at(0, 0, 0, 0), -240),
        (date(1988, 12, 1).at(0, 0, 0, 0), -300),
        // The last April change `UNTIL` still allows, and the year after,
        // when the change came in March.
        (date(2006, 4, 3).at(0, 0, 0, 0), -240),
        (date(2007, 3, 10).at(0, 0, 0, 0), -300),
        (date(2007, 3, 12).at(0, 0, 0, 0), -240),
        (date(2026, 3, 9).at(0, 0, 0, 0), -240),
        (date(2026, 12, 1).at(0, 0, 0, 0), -300),
    ] {
        assert_eq!(offset(body, at), Some(minutes), "{at}");
    }
}

/// The zone a definition matches keeps its clock past the year it was matched
/// for, and one that changes on other dates is not matched.
#[test]
fn a_definition_matches_the_zone_with_the_same_changes_only() {
    let here = zones(EU);
    assert_eq!(here.defined["Here"].known_zone(2026), Some("Europe/Berlin"));
    let moved = EU.replace("BYMONTH=10;BYDAY=-1SU", "BYMONTH=10;BYDAY=2SU");
    assert_eq!(zones(&moved).defined["Here"].known_zone(2026), None);
    let later = EU.replace("19961027T030000", "19961027T040000");
    assert_eq!(
        zones(&later).defined["Here"].known_zone(2026),
        None,
        "an hour's difference on the night itself"
    );
}

#[test]
fn a_definition_names_its_zone_through_libicals_extension() {
    let lines: Vec<String> = "BEGIN:VTIMEZONE\nTZID:Custom 1\nX-LIC-LOCATION:Asia/Tokyo\n\
BEGIN:STANDARD\nDTSTART:19700101T000000\nTZOFFSETFROM:+0900\nTZOFFSETTO:+0900\n\
END:STANDARD\nEND:VTIMEZONE"
        .lines()
        .map(str::to_string)
        .collect();
    let at = date(2026, 1, 1).at(0, 0, 0, 0);
    assert!(matches!(
        Zones::read(&lines).resolve("Custom 1", at),
        Reading::Zone(name) if name == "Asia/Tokyo"
    ));
}

/// A definition this build cannot follow gives no answer rather than half of
/// one: the time is then reported as unknown.
#[test]
fn a_definition_that_cannot_be_followed_is_not_used() {
    let at = date(2026, 1, 1).at(0, 0, 0, 0);
    let many = format!("RDATE:{}\n", vec!["20260101T000000"; 1_001].join(","));
    for bad in [
        EU.replace("FREQ=YEARLY;BYMONTH=3", "FREQ=MONTHLY;BYMONTH=3"),
        EU.replace("BYMONTH=3;BYDAY=-1SU", "BYMONTH=3;BYDAY=SU"),
        EU.replace("BYMONTH=3;BYDAY=-1SU", "BYMONTH=3;BYDAY=-1SU;COUNT=4"),
        EU.replace("BYMONTH=3;", "BYMONTH=0;"),
        EU.replace("BYMONTH=3;", "BYMONTH=13;"),
        EU.replace("BYDAY=-1SU", "BYMONTHDAY=32"),
        EU.replace("BYDAY=-1SU", "BYMONTHDAY=-32"),
        EU.repeat(25),
        EU.replace("BYDAY=-1SU", "BYMONTHDAY=31,32;BYDAY=SU"),
        EU.replace("BYMONTH=3;BYDAY=-1SU", "BYMONTH=2;BYMONTHDAY=30"),
        EU.replace("TZOFFSETTO:+0100", "TZOFFSETTO:one hour"),
        EU.replace("TZOFFSETTO:+0100", "TZOFFSETTO:+0160"),
        EU.replace("TZOFFSETFROM:+0200\n", ""),
        EU.replace("DTSTART:19961027T030000", "DTSTART:19961027T030000Z"),
        EU.replace("END:STANDARD", &format!("{many}END:STANDARD")),
        String::new(),
    ] {
        assert!(matches!(zones(&bad).resolve("Here", at), Reading::Unknown));
    }
}

/// The ends of the year, and the days that come only in some years.
#[test]
fn a_rule_for_a_day_some_year_has_is_followed() {
    for day in [
        "1;BYMONTHDAY=1",
        "12;BYMONTHDAY=31",
        "2;BYMONTHDAY=29",
        "2;BYDAY=5SU",
    ] {
        let rule = EU.replace("3;BYDAY=-1SU", day);
        assert!(zones(&rule).defined.contains_key("Here"), "{day}");
    }
}

/// `-1` is the last day of the month, and a day listed again is not kept.
#[test]
fn month_days_count_from_either_end_and_only_once() {
    let day = |month_days: &str| {
        let rule = format!("FREQ=YEARLY;BYMONTH=2;BYMONTHDAY={month_days}");
        yearly(&rule, date(1970, 1, 1).at(2, 0, 0, 0)).map(|rule| rule.day)
    };
    for (rule, last) in [("-1", [28, 29]), ("-1,-4;BYDAY=SA", [28, 26])] {
        let read = [2026, 2028].map(|year| day(rule)?.in_year(year));
        assert_eq!(read.map(|on| on.map(Date::day)), last.map(Some), "{rule}");
    }
    let long = format!("{}7;BYDAY=SU", "1,".repeat(1_000));
    assert!(matches!(day(&long), Some(YearDay::Among { days, .. }) if days == [1, 7]));
    assert!(zones(&EU.repeat(20)).defined.contains_key("Here"));
    let deep = "/a".repeat(200) + "/Asia/Tokyo";
    assert_eq!(known_name(&deep), None);
}

/// A `BYDAY` ordinal is refused outside the five weeks a month can hold, down
/// to the least an `i8` can: `-128` has no positive counterpart to compare.
#[test]
fn a_weekday_ordinal_outside_a_month_is_refused() {
    for nth in [-5, -1, 1, 5] {
        let read = weekday_value(&format!("{nth}SU"));
        assert_eq!(read, Some((Some(nth), Weekday::Sunday)), "{nth}SU");
    }
    for nth in ["-129", "-128", "-127", "-6", "0", "6", "127", "128"] {
        assert_eq!(weekday_value(&format!("{nth}SU")), None, "{nth}SU");
        let rule = EU.replace("BYMONTH=3;BYDAY=-1SU", &format!("BYMONTH=3;BYDAY={nth}SU"));
        let at = date(2026, 1, 1).at(0, 0, 0, 0);
        assert!(
            matches!(zones(&rule).resolve("Here", at), Reading::Unknown),
            "{nth}SU"
        );
    }
}

/// Every other number a definition supplies, at the ends of what it can spell:
/// none may overflow, whatever the answer is.
#[test]
fn a_definition_of_extreme_numbers_is_read_without_overflow() {
    let swing = "\
BEGIN:DAYLIGHT\nTZOFFSETFROM:-255959\nTZOFFSETTO:+255959\nDTSTART:00000101T000000\n\
RRULE:FREQ=YEARLY;BYMONTH=1;BYDAY=-5SU\nEND:DAYLIGHT\n\
BEGIN:STANDARD\nTZOFFSETFROM:+255959\nTZOFFSETTO:-255959\nDTSTART:00000701T000000\n\
RDATE:99991231T235959\nRRULE:FREQ=YEARLY;UNTIL=99991231T235959\nEND:STANDARD\n";
    let rules = [
        "BYMONTH=-128",
        "BYMONTH=127",
        "BYMONTHDAY=127",
        "BYMONTHDAY=-128",
        "BYMONTH=1;BYMONTHDAY=127;BYDAY=SU",
        "UNTIL=00000101",
        "UNTIL=99991231T235959Z",
        "INTERVAL=-9223372036854775808",
        "COUNT=18446744073709551616",
        "BYSETPOS=-2147483648",
    ];
    let ruled = rules.map(|rule| swing.replace("BYMONTH=1;BYDAY=-5SU", rule));
    for body in ruled.iter().map(String::as_str).chain([swing]) {
        for at in [
            date(0, 1, 1).at(0, 0, 0, 0),
            date(2026, 7, 1).at(0, 0, 0, 0),
            date(9998, 1, 1).at(0, 0, 0, 0),
            date(9999, 12, 31).at(23, 59, 59, 0),
        ] {
            zones(body).resolve("Here", at);
            // The same definition, held against the zone it is named for.
            let named = body.replacen("BEGIN", "X-LIC-LOCATION:Europe/Berlin\nBEGIN", 1);
            zones(&named).resolve("Here", at);
        }
    }
    // One past the widest offset `jiff` holds, and the most the digits spell.
    for (value, seconds) in [
        ("+255959", Some(93_599)),
        ("-255959", Some(-93_599)),
        ("+260000", None),
        ("-995959", None),
    ] {
        assert_eq!(offset_value(value).map(Offset::seconds), seconds, "{value}");
    }
}

/// A definition of `tzid` that keeps one offset.
fn fixed(tzid: &str, offset: &str) -> Zones {
    let lines: Vec<String> = format!(
        "BEGIN:VTIMEZONE\nTZID:{tzid}\nBEGIN:STANDARD\nTZOFFSETFROM:{offset}\n\
TZOFFSETTO:{offset}\nDTSTART:19700101T000000\nEND:STANDARD\nEND:VTIMEZONE"
    )
    .lines()
    .map(str::to_string)
    .collect();
    Zones::read(&lines)
}

/// The zone `tzid` is read in, and whether its definition contradicts it.
fn named(zones: &mut Zones, tzid: &str, at: DateTime) -> (String, bool) {
    match zones.resolve(tzid, at) {
        Reading::Zone(name) => (name, false),
        Reading::Contradicted(name) => (name, true),
        Reading::Moment(_) | Reading::Unknown => panic!("{tzid} is a known zone"),
    }
}

/// The name decides, and a definition of some other zone is told apart from
/// it, at a time the two agree on as at one they do not.
#[test]
fn a_definition_of_another_zone_contradicts_the_name() {
    let summer = date(2026, 7, 2).at(9, 0, 0, 0);
    let winter = date(2026, 1, 2).at(9, 0, 0, 0);
    let mut tokyo = fixed("Eastern Standard Time", "+0900");
    let eastern = "America/New_York".to_owned();
    for at in [summer, winter] {
        assert_eq!(
            named(&mut tokyo, "Eastern Standard Time", at),
            (eastern.clone(), true)
        );
    }
    // Chicago's clock in winter, and in summer New York's own in winter.
    let mut chicago = fixed("America/New_York", "-0600");
    assert_eq!(
        named(&mut chicago, "America/New_York", winter),
        (eastern, true)
    );
    // Lagos keeps Berlin's winter clock: nothing read in winter is wrong.
    let mut lagos = fixed("Africa/Lagos", "+0100");
    assert!(!named(&mut lagos, "Africa/Lagos", winter).1);
    let mut here = zones(EU);
    let berlin = here.defined.remove("Here").unwrap();
    here.defined.insert("Europe/London".to_owned(), berlin);
    for at in [summer, winter] {
        let read = named(&mut here, "Europe/London", at);
        assert_eq!(read, ("Europe/London".to_owned(), true), "{at}");
    }
}

/// What ordinary files hold is an hour out at times and contradicts nothing:
/// today's American rule written as if from 1970, for a meeting in 2005; a
/// clock change Turkey and Brazil have since dropped, for one still to come;
/// and a zone cut down to its standard time.
#[test]
fn an_old_or_simplified_definition_contradicts_nothing() {
    const NEW_YORK: &str = "\
BEGIN:DAYLIGHT\nTZOFFSETFROM:-0500\nTZOFFSETTO:-0400\nDTSTART:19700308T020000\n\
RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=2SU\nEND:DAYLIGHT\n\
BEGIN:STANDARD\nTZOFFSETFROM:-0400\nTZOFFSETTO:-0500\nDTSTART:19701101T020000\n\
RRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=1SU\nEND:STANDARD\n";
    const ISTANBUL: &str = "\
BEGIN:DAYLIGHT\nTZOFFSETFROM:+0200\nTZOFFSETTO:+0300\nDTSTART:19700329T030000\n\
RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU\nEND:DAYLIGHT\n\
BEGIN:STANDARD\nTZOFFSETFROM:+0300\nTZOFFSETTO:+0200\nDTSTART:19701025T040000\n\
RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU\nEND:STANDARD\n";
    const SAO_PAULO: &str = "\
BEGIN:DAYLIGHT\nTZOFFSETFROM:-0300\nTZOFFSETTO:-0200\nDTSTART:19701018T000000\n\
RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=3SU\nEND:DAYLIGHT\n\
BEGIN:STANDARD\nTZOFFSETFROM:-0200\nTZOFFSETTO:-0300\nDTSTART:19700215T000000\n\
RRULE:FREQ=YEARLY;BYMONTH=2;BYDAY=3SU\nEND:STANDARD\n";
    const PARIS: &str = "BEGIN:STANDARD\nTZOFFSETFROM:+0100\nTZOFFSETTO:+0100\n\
DTSTART:19700101T000000\nEND:STANDARD\n";
    for (tzid, iana, body, at) in [
        (
            "Eastern Standard Time",
            "America/New_York",
            NEW_YORK,
            date(2005, 3, 20),
        ),
        (
            "Europe/Istanbul",
            "Europe/Istanbul",
            ISTANBUL,
            date(2026, 1, 5),
        ),
        (
            "America/Sao_Paulo",
            "America/Sao_Paulo",
            SAO_PAULO,
            date(2026, 1, 5),
        ),
        ("Europe/Paris", "Europe/Paris", PARIS, date(2026, 7, 2)),
    ] {
        let at = at.at(9, 0, 0, 0);
        let mut file = zones(body);
        let definition = file.defined.remove("Here").unwrap();
        assert!(definition.reads_apart(iana, at), "{tzid} is an hour out");
        file.defined.insert(tzid.to_owned(), definition);
        assert_eq!(named(&mut file, tzid, at), (iana.to_owned(), false));
    }
}
