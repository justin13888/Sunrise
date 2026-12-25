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
