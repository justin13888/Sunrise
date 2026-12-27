use super::super::{read, ICalNotice, NoticeCode};
use super::{cut, EventNotices, Notices, MAX_LISTED, MAX_LISTED_IN_FILE, MAX_QUOTED};
use crate::ical_map::{group_events, map_event, MappedEvent, MAX_RULE_STEPS};
use std::cell::Cell;
use std::fmt::Write as _;

thread_local! {
    static WORK: Cell<usize> = const { Cell::new(0) };
}

/// See the module: the total of this thread's steps.
pub(crate) fn count_work(steps: usize) {
    WORK.with(|work| work.set(work.get() + steps));
}

/// A calendar of one event, with `lines` in it and `after` behind it.
fn event(uid: &str, lines: &str, after: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:{uid}\nDTSTART:20000101T090000\n\
         DTEND:20000101T100000\n{lines}END:VEVENT\n{after}END:VCALENDAR\n"
    )
}

/// `count` lines or values, each written from its number.
fn many(count: u32, one: impl Fn(u32) -> String) -> String {
    (0..count).fold(String::new(), |mut all, i| {
        let _ = write!(all, "{}", one(i));
        all
    })
}

/// The date `i` days after 1 January 2000, as `YYYYMMDD`.
fn day(i: u32) -> String {
    jiff::civil::date(2000, 1, 1)
        .saturating_add(jiff::SignedDuration::from_hours(24 * i64::from(i)))
        .strftime("%Y%m%d")
        .to_string()
}

/// An `EXDATE` line of `count` dates in a row, `from` days after the first.
fn exdate(params: &str, from: u32, count: u32) -> String {
    let dates = many(count, |i| format!("{}T090000,", day(i + from)));
    format!("EXDATE{params}:{dates}\n")
}

/// An event that repeats by `rule` from 2000, without one day in 2272.
fn far(rule: &str, i: u32) -> String {
    format!(
        "BEGIN:VEVENT\nUID:{i}\nDTSTART:20000101T090000\nDTEND:20000101T100000\n\
         RRULE:{rule}\nEXDATE:22720101T090000\nEND:VEVENT\n"
    )
}

/// `count` events of 120-byte `UID`s with 50 unknown properties each, named by
/// `name` from how many came before them in the file.
fn many_small_events(count: u32, name: impl Fn(u32) -> u32) -> String {
    events(count, |i| {
        let lines = many(50, |j| format!("X-{:X}:\n", name(i * 50 + j)));
        format!("BEGIN:VEVENT\nUID:{i:0>120}\n{lines}END:VEVENT\n")
    })
}

/// Files whose zone definitions are made to cost more than their size.
fn zone_shapes() -> Vec<(&'static str, String)> {
    let elsewhere = format!(
        "BEGIN:VTIMEZONE\nTZID:Europe/Paris\nBEGIN:STANDARD\nDTSTART:00000101T000000\n\
         TZOFFSETFROM:+0900\nTZOFFSETTO:+0900\n{}END:STANDARD\nEND:VTIMEZONE\n",
        many(900, |i| format!("RDATE:{}T000000\n", day(i)))
    );
    let rules = format!(
        "BEGIN:VTIMEZONE\nTZID:Europe/Paris\n{}END:VTIMEZONE\n",
        many(47, |i| {
            format!(
                "BEGIN:STANDARD\nDTSTART:19700101T00{i:02}00\nTZOFFSETFROM:+0900\n\
                 TZOFFSETTO:+09{i:02}\nRRULE:FREQ=YEARLY\nEND:STANDARD\n"
            )
        })
    );
    let times = many(1_000, |i| {
        format!(
            "BEGIN:DAYLIGHT\nDTSTART:{}T000000\nTZOFFSETFROM:+0900\nTZOFFSETTO:+0{}00\n\
             END:DAYLIGHT\n",
            day(i),
            i % 10
        )
    });
    let times = format!("BEGIN:VTIMEZONE\nTZID:Europe/Paris\n{times}END:VTIMEZONE\n");
    let years = many(9_999, |i| format!("{i:04}0601T090000,"));
    vec![
        (
            "a definition of another zone and a date in every year",
            event(
                "a",
                &format!("EXDATE;TZID=Europe/Paris:{years}\n"),
                &elsewhere,
            ),
        ),
        (
            "a definition with many rules and many dates",
            event("a", &exdate(";TZID=Europe/Paris", 0, 20_000), &rules),
        ),
        (
            "a definition with many changes and many dates",
            event("a", &exdate(";TZID=Europe/Paris", 0, 20_000), &times),
        ),
    ]
}

/// Files made to cost more than their size, each a product of two things a file
/// can hold many of. Those about zones are [`zone_shapes`].
fn shapes() -> Vec<(&'static str, String)> {
    let long = "n".repeat(100_000);
    let nonsense = many(20_000, |i| format!("x{i},"));
    let zones = many(5_000, |i| format!("EXDATE;TZID=Z{i}:20000101T090000\n"));
    let overrides = many(4_000, |i| {
        let day = day(i + 80_000);
        format!(
            "BEGIN:VEVENT\nUID:a\nRECURRENCE-ID:{day}T090000\n\
             DTSTART:{day}T110000\nDURATION:{i}\nEND:VEVENT\n"
        )
    });
    let lines = |lines: &str| event("a", lines, "");
    let of_long_uid = |lines: &str| event(&long, lines, "");
    vec![
        (
            "a long zone name and many dates",
            lines(&exdate(&format!(";TZID={long}"), 0, 20_000)),
        ),
        (
            "many parameters and many dates",
            lines(&exdate(&";a=b".repeat(25_000), 0, 20_000)),
        ),
        (
            "a long UID and many values that do not parse",
            of_long_uid(&format!("EXDATE:{nonsense}\n")),
        ),
        ("a long UID and many unknown zones", of_long_uid(&zones)),
        (
            "a long UID and many unknown properties",
            of_long_uid(&many(20_000, |i| format!("X-{i}:\n"))),
        ),
        (
            "a long UID and many unread components",
            of_long_uid(&many(9_000, |i| format!("BEGIN:X{i}\nEND:X{i}\n"))),
        ),
        (
            "many events of centuries, each without one day",
            events(3_000, |i| far("FREQ=DAILY", i)),
        ),
        (
            "many counted events of centuries, each without one day",
            events(3_000, |i| far("FREQ=WEEKLY;COUNT=99999", i)),
        ),
        (
            "many small events with a long UID and many properties each",
            many_small_events(1_000, |i| i % 676),
        ),
        (
            "many small events, each with properties of its own",
            many_small_events(800, |i| i),
        ),
        (
            "many small events, each with more properties than are listed",
            events(1_000, |i| {
                let lines = many(60, |j| format!("X-{j}:\n"));
                format!("BEGIN:VEVENT\nUID:{i}\n{lines}END:VEVENT\n")
            }),
        ),
        (
            "many components of no event",
            format!(
                "BEGIN:VCALENDAR\n{}END:VCALENDAR\n",
                "BEGIN:VTODO\nEND:VTODO\n".repeat(20_000)
            ),
        ),
        (
            "many events with long rules",
            events(800, |i| {
                far(
                    &format!("FREQ=YEARLY;BYDAY=TU;BYMONTHDAY={}1", "1,".repeat(200)),
                    i,
                )
            }),
        ),
        (
            "a rule that runs for centuries and many dates it lacks",
            of_long_uid(&format!(
                "RRULE:FREQ=DAILY;INTERVAL=2\n{}",
                exdate("", 80_000, 12_000)
            )),
        ),
        (
            "a long rule and many dates",
            lines(&format!(
                "RRULE:FREQ=DAILY;BYDAY=MO{}\n{}",
                ",MO".repeat(30_000),
                exdate("", 0, 12_000)
            )),
        ),
        (
            "a rule that runs for centuries and many overrides",
            event("a", "RRULE:FREQ=DAILY\n", &overrides),
        ),
    ]
}

/// What an import of `text` maps, and everything it says, with `steps` to
/// follow its rules in: the import itself, short of the vault.
fn imported_within(text: &str, steps: &mut usize) -> (Vec<MappedEvent>, Vec<ICalNotice>) {
    let mut notices = Notices::default();
    let file = read(text, &mut notices).expect("a calendar");
    let mut events = Vec::new();
    for group in group_events(&file) {
        let mut own = EventNotices::default();
        match map_event(group.event, &group.overrides, None, steps, &mut own) {
            Ok(mapped) => events.push(mapped),
            Err(why) => own.push(NoticeCode::Skipped, &why),
        }
        notices.of_event(&group.event.uid, own);
    }
    (events, notices.into_vec())
}

fn imported(text: &str) -> (Vec<MappedEvent>, Vec<ICalNotice>) {
    imported_within(text, &mut MAX_RULE_STEPS.clone())
}

/// A calendar of `count` events, each written by `one` from its number.
fn events(count: u32, one: impl Fn(u32) -> String) -> String {
    format!("BEGIN:VCALENDAR\n{}END:VCALENDAR\n", many(count, one))
}

/// Google writes `UID` after the times, so a notice about a time is raised
/// before the event has a name. It gets the name all the same.
#[test]
fn a_notice_raised_before_the_uid_names_its_event() {
    let (_, notices) = imported(
        "BEGIN:VCALENDAR\nBEGIN:VEVENT\nDTSTART;TZID=Mars/Olympus:20260302T090000\n\
         DTEND;TZID=Mars/Olympus:20260302T100000\nBEGIN:VALARM\nEND:VALARM\n\
         UID:late@google.com\nEND:VEVENT\nEND:VCALENDAR\n",
    );
    assert_eq!(notices.len(), 2, "{notices:?}");
    for notice in &notices {
        assert_eq!(notice.uid.as_deref(), Some("late@google.com"), "{notice:?}");
    }
}

/// Fifty small problems do not hide a loss, nor a zone: each kind has its own
/// fifty lines and its own count.
#[test]
fn many_problems_of_one_kind_leave_the_others_listed_and_counted() {
    let stray = exdate("", 0, 60).replace("T09", "T10");
    let dropped = |i: u32| {
        format!(
            "BEGIN:VEVENT\nUID:a\nRECURRENCE-ID:{0}T100000\nDTSTART:{0}T120000\n\
             DTEND:{0}T130000\nEND:VEVENT\n",
            day(i)
        )
    };
    let (_, notices) = imported(&event(
        "a",
        &format!("RRULE:FREQ=DAILY\n{stray}"),
        &many(1, dropped),
    ));
    let losses = |notices: &[ICalNotice]| -> Vec<String> {
        notices
            .iter()
            .filter(|n| n.code == NoticeCode::Skipped)
            .map(|n| n.detail.clone())
            .collect()
    };
    assert_eq!(losses(&notices).len(), 1, "{notices:?}");
    assert!(losses(&notices)[0].contains(&day(0)), "{notices:?}");

    // Past fifty, a loss is counted as a loss.
    let (_, notices) = imported(&event(
        "a",
        &format!("RRULE:FREQ=DAILY\n{stray}"),
        &many(53, dropped),
    ));
    let losses = losses(&notices);
    assert_eq!(losses.len(), 51, "{losses:?}");
    assert!(losses[50].starts_with("3 more"), "{losses:?}");
    let strays: Vec<_> = notices
        .iter()
        .filter(|n| n.code == NoticeCode::UnmappedProperty)
        .collect();
    assert_eq!(strays.len(), 51);
    assert!(strays[50].detail.starts_with("10 more"), "{strays:?}");
}

/// The count is of different things, as the list is: a zone past the fiftieth
/// is one more, on however many dates.
#[test]
fn what_is_past_the_limit_is_counted_once_however_often_it_is_said() {
    let zones = many(53, |i| {
        let line = exdate(&format!(";TZID=Zone{i}"), 0, 40);
        format!("{line}{line}")
    });
    let (_, notices) = imported(&event("a", &zones, ""));
    let zones: Vec<_> = notices
        .iter()
        .filter(|n| n.code == NoticeCode::UnknownTimezone)
        .collect();
    assert_eq!(zones.len(), 51);
    assert!(zones[50].detail.starts_with("3 more"), "{:?}", zones[50]);
}

/// A series and its edited occurrences are one event to the person who reads
/// the report, though the file writes each as a `VEVENT`.
#[test]
fn a_series_and_its_overrides_say_a_thing_once() {
    let zone = ";TZID=Mars/Olympus";
    let overrides = many(60, |i| {
        let day = day(i);
        format!(
            "BEGIN:VEVENT\nUID:a\nRECURRENCE-ID{zone}:{day}T090000\n\
             DTSTART{zone}:{day}T110000\nDTEND{zone}:{day}T120000\nX-A:\nEND:VEVENT\n"
        )
    });
    let series = event("a", "RRULE:FREQ=DAILY\nX-A:\n", &overrides)
        .replace("DTSTART:", "DTSTART;TZID=Mars/Olympus:")
        .replace("DTEND:", "DTEND;TZID=Mars/Olympus:");
    let (events, notices) = imported(&series);
    assert_eq!(events[0].fields.exceptions.len(), 60);
    assert_eq!(notices.len(), 2, "{notices:?}");
    // Another event says it again: it is another meeting that moved.
    let other = "BEGIN:VEVENT\nUID:b\nX-A:\nDTSTART:20260101\nEND:VEVENT\nEND:VCALENDAR";
    let (_, notices) = imported(&series.replace("END:VCALENDAR", other));
    assert_eq!(notices.len(), 3, "{notices:?}");
}

/// A file whose rules take longer to follow than one import has: what is not
/// looked up is said, whichever event it is in, and the events all come.
#[test]
fn a_file_has_one_budget_for_following_its_rules() {
    // Each takes 3,264 months of 47 steps to count, and is right: the 1st of
    // January is an occurrence.
    let text = events(200, |i| far("FREQ=MONTHLY;COUNT=99999", i));
    let budget = 10_000_000;
    let mut left = budget;
    WORK.with(|work| work.set(0));
    let (mapped, notices) = imported_within(&text, &mut left);
    let spent = budget - left;
    assert!((9_000_000..=budget).contains(&spent), "{spent}");
    assert!(WORK.with(Cell::get) >= spent, "the steps are counted");

    assert_eq!(mapped.len(), 200);
    assert!(mapped.iter().all(|m| m.fields.rrule.is_some()));
    let kept = mapped.iter().filter(|m| m.fields.exceptions.len() == 1);
    assert_eq!(kept.count(), budget / (3_265 * 47));
    assert_eq!(notices.len(), 200 - budget / (3_265 * 47));
    for notice in &notices {
        assert!(notice.detail.contains("22720101T090000"), "{notice:?}");
        assert!(notice.detail.contains("too long to follow"), "{notice:?}");
    }
}

/// An override past the budget is a loss, and is reported as one.
#[test]
fn an_override_past_the_budget_is_reported_as_a_loss() {
    let text = event(
        "a",
        "RRULE:FREQ=DAILY\n",
        "BEGIN:VEVENT\nUID:a\nRECURRENCE-ID:20000102T090000\n\
         DTSTART:20000102T110000\nDTEND:20000102T120000\nEND:VEVENT\n",
    );
    let (mapped, notices) = imported_within(&text, &mut 0);
    assert!(mapped[0].fields.exceptions.is_empty());
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].code, NoticeCode::Skipped);
    assert!(notices[0].detail.contains("20000102T090000"));
}

/// A large export of ordinary series, ten years of each, comes whole and
/// takes a small part of the budget: 10,000 series, every one with a cancelled
/// occurrence at its end.
#[test]
fn a_large_ordinary_export_is_never_cut() {
    let rules = [
        ("FREQ=DAILY", "20091231"),
        ("FREQ=DAILY;COUNT=3653", "20091231"),
        ("FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR", "20091231"),
        ("FREQ=WEEKLY;COUNT=522;BYDAY=SA", "20091226"),
        ("FREQ=WEEKLY;INTERVAL=2;UNTIL=20100101T000000", "20091219"),
        ("FREQ=MONTHLY;COUNT=120", "20091201"),
        ("FREQ=MONTHLY;BYDAY=FR;BYSETPOS=-1;COUNT=120", "20091225"),
        ("FREQ=MONTHLY;BYMONTHDAY=15", "20091215"),
        ("FREQ=YEARLY;COUNT=10", "20090101"),
        (
            "FREQ=YEARLY;BYMONTH=11;BYDAY=TH;BYSETPOS=4;COUNT=10",
            "20091126",
        ),
    ];
    let text = events(10_000, |i| {
        let (rule, last) = rules[i as usize % rules.len()];
        format!(
            "BEGIN:VEVENT\nUID:{i}@example.com\nSUMMARY:Meeting {i}\n\
             DTSTART;TZID=Europe/Berlin:20000101T090000\n\
             DTEND;TZID=Europe/Berlin:20000101T100000\nRRULE:{rule}\n\
             EXDATE;TZID=Europe/Berlin:{last}T090000\nEND:VEVENT\n"
        )
    });
    let mut left = MAX_RULE_STEPS;
    let (mapped, notices) = imported_within(&text, &mut left);
    assert!(notices.is_empty(), "{:?}", &notices[..1]);
    assert_eq!(mapped.len(), 10_000);
    assert!(mapped.iter().all(|m| m.fields.exceptions.len() == 1));
    let spent = MAX_RULE_STEPS - left;
    assert!(spent < MAX_RULE_STEPS / 10, "{spent} steps");
}

/// What `notices` take in memory, in bytes.
fn bytes_of(notices: &[ICalNotice]) -> usize {
    notices
        .iter()
        .map(|n| size_of::<ICalNotice>() + n.detail.len() + n.uid.as_ref().map_or(0, String::len))
        .sum()
}

/// What an import holds and what it does stay in proportion to the file,
/// whichever two things the file has many of.
#[test]
fn no_file_makes_an_import_hold_or_do_more_than_its_size_allows() {
    for (shape, text) in shapes().into_iter().chain(zone_shapes()) {
        assert!((100_000..500_000).contains(&text.len()), "{shape}");
        WORK.with(|work| work.set(0));
        let (_, notices) = imported(&text);
        let held = bytes_of(&notices);
        assert!(held < text.len(), "{shape}: {held} bytes held");
        // For each value of the file, a notice's length at most, or looking in
        // one zone's rules or one period of an event's.
        let work = WORK.with(Cell::get);
        let most = 20 * text.len();
        assert!(work <= most, "{shape}: {work} steps, over {most}");
    }
}

#[test]
fn a_long_text_is_cut_at_a_character() {
    assert_eq!(cut("short", 5), "short");
    assert_eq!(cut("shorter", 5), "short…");
    assert_eq!(cut("aéé", 4), "aé…");
}

/// An event says a thing once wherever in the file it is said, lists so many
/// of each kind, and counts the different ones past them.
#[test]
fn an_event_lists_each_kind_to_its_limit_and_counts_the_rest() {
    let mut notices = Notices::default();
    // The second time brings two new things of the one kind, and no new one of
    // the other.
    for (values, zones) in [(MAX_LISTED + 1, MAX_LISTED), (MAX_LISTED + 3, 1)] {
        for uid in ["one", "two"] {
            let mut own = EventNotices::default();
            for i in 0..values {
                for _ in 0..2 {
                    own.push(NoticeCode::BadValue, &format!("thing {i}"));
                }
            }
            for i in 0..zones {
                own.push(NoticeCode::UnknownTimezone, &format!("thing {i}"));
            }
            notices.of_event(uid, own);
        }
    }
    let all = notices.into_vec();
    for uid in ["one", "two"] {
        let of = |code| -> Vec<&str> {
            all.iter()
                .filter(|n| n.uid.as_deref() == Some(uid) && n.code == code)
                .map(|n| n.detail.as_str())
                .collect()
        };
        let values = of(NoticeCode::BadValue);
        assert_eq!(values.len(), MAX_LISTED + 1);
        assert_eq!((values[0], values[49]), ("thing 0", "thing 49"));
        assert_eq!(
            values[MAX_LISTED],
            "3 more of this kind in this event, not listed"
        );
        assert_eq!(of(NoticeCode::UnknownTimezone).len(), MAX_LISTED);
    }
    assert_eq!(all.len(), 2 * (2 * MAX_LISTED + 1));
}

/// A thing said of no event, or of one with no `UID`, is no repeat of another.
#[test]
fn what_no_event_is_named_for_is_no_repeat() {
    let mut notices = Notices::default();
    for _ in 0..2 {
        notices.push(NoticeCode::UnsupportedComponent, "same");
        let mut own = EventNotices::default();
        own.push(NoticeCode::Skipped, "same");
        notices.of_event("", own);
    }
    let all = notices.into_vec();
    assert_eq!(all.len(), 4);
    assert!(all.iter().all(|n| n.uid.is_none()));
}

/// How many losses of kind `code` the notices stand for: one each, or as many
/// as a count says.
fn stood_for(notices: &[ICalNotice], code: NoticeCode) -> usize {
    notices
        .iter()
        .filter(|n| n.code == code)
        .map(|n| match n.detail.split_once(" more of this kind") {
            Some((more, _)) => more.parse().expect("a number"),
            None => 1,
        })
        .sum()
}

/// A file lists so much of each kind, whichever events it is about, and the
/// rest is counted by kind: the counts and the lines add up to every loss.
#[test]
fn a_file_lists_each_kind_to_its_limit_and_counts_the_rest() {
    let of_kind = |notices: &[ICalNotice], code| notices.iter().filter(|n| n.code == code).count();
    // Each event says 60 things of its own of one kind, and one that every
    // event says of another.
    let mut notices = Notices::default();
    for i in 0..700 {
        let mut own = EventNotices::default();
        for j in 0..MAX_LISTED + 10 {
            own.push(NoticeCode::UnmappedProperty, &format!("{i} {j}"));
        }
        own.push(NoticeCode::Skipped, "same");
        notices.of_event(&format!("{i}"), own);
    }
    notices.push(NoticeCode::BadValue, "alone");
    let all = notices.into_vec();
    let last = |code| {
        let last = all.iter().rfind(|n| n.code == code).expect("a notice");
        (last.uid.as_deref(), last.detail.as_str())
    };

    let unmapped = NoticeCode::UnmappedProperty;
    assert_eq!(stood_for(&all, unmapped), 700 * (MAX_LISTED + 10));
    assert!(of_kind(&all, unmapped) <= 2 * MAX_LISTED_IN_FILE + 1);
    // One count for all of it: no event's own count leaves out what the file
    // did not list of that event.
    let counts = all
        .iter()
        .filter(|n| n.detail.contains(" more of this kind"));
    assert_eq!(counts.filter(|n| n.code == unmapped).count(), 1);
    assert!(last(unmapped).1.ends_with("in this file, not listed"));

    // The first to say it, and the repeats that have room.
    assert_eq!(stood_for(&all, NoticeCode::Skipped), 700);
    assert_eq!(
        of_kind(&all, NoticeCode::Skipped),
        MAX_LISTED_IN_FILE / 2 + 2
    );
    assert_eq!(
        last(NoticeCode::Skipped),
        (None, "449 more of this kind in this file, not listed")
    );
    assert_eq!(last(NoticeCode::BadValue), (None, "alone"));
}

/// Ten thousand meetings with attendees do not hide the one whose rule was
/// dropped, though both are losses of one kind.
#[test]
fn what_many_events_repeat_does_not_hide_what_one_says() {
    let meetings = events(10_000, |i| {
        let rule = if i == 9_999 {
            "RRULE:FREQ=HOURLY\n"
        } else {
            ""
        };
        format!(
            "BEGIN:VEVENT\nUID:{i}\nDTSTART:20260302T090000Z\nDTEND:20260302T100000Z\n\
             ATTENDEE:mailto:a@example.com\n{rule}END:VEVENT\n"
        )
    });
    let (_, notices) = imported(&meetings);
    let rules: Vec<_> = notices
        .iter()
        .filter(|n| n.detail.starts_with("RRULE"))
        .collect();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].uid.as_deref(), Some("9999"));
    assert_eq!(stood_for(&notices, NoticeCode::UnmappedProperty), 10_001);
}

/// Nor do three hundred with attendees and an organizer hide forty that all lose
/// the same rule: what two texts repeat leaves room for a third.
#[test]
fn what_most_events_repeat_does_not_hide_what_some_repeat() {
    let meetings = events(300, |i| {
        let rule = if i < 260 { "" } else { "RRULE:FREQ=HOURLY\n" };
        format!(
            "BEGIN:VEVENT\nUID:{i}\nDTSTART:20260302T090000Z\nDTEND:20260302T100000Z\n\
             ATTENDEE:mailto:a@example.com\nORGANIZER:mailto:b@example.com\n{rule}END:VEVENT\n"
        )
    });
    let (_, notices) = imported(&meetings);
    let rules = notices.iter().filter(|n| n.detail.starts_with("RRULE"));
    assert_eq!(rules.filter(|n| n.uid.is_some()).count(), 40);
    assert_eq!(stood_for(&notices, NoticeCode::UnmappedProperty), 640);
}

/// A file cut short inside an event still says what it had found there.
#[test]
fn a_file_cut_short_inside_an_event_keeps_its_notices() {
    let (_, notices) = imported("BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:a\nX-A:\n");
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].uid.as_deref(), Some("a"));
}

#[test]
fn a_long_uid_is_cut_in_a_notice() {
    let notice = ICalNotice::new(NoticeCode::Skipped, &"u".repeat(1_000), "x");
    assert_eq!(notice.uid.map(|u| u.len()), Some(MAX_QUOTED + "…".len()));
}
