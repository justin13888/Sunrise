use super::super::{parse, ICalNotice, NoticeCode};
use super::{cut, Notices, MAX_PER_EVENT, MAX_QUOTED};
use crate::ical_map::{event_to_block, group_events};
use std::cell::Cell;
use std::fmt::Write as _;
use sunrise_domain::routine_gen::MAX_PERIODS;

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

/// Files made to cost more than their size, each a product of two things a file
/// can hold many of.
fn shapes() -> Vec<(&'static str, String)> {
    let long = "n".repeat(100_000);
    let nonsense = many(20_000, |i| format!("x{i},"));
    let zones = many(5_000, |i| format!("EXDATE;TZID=Z{i}:20000101T090000\n"));
    let elsewhere = format!(
        "BEGIN:VTIMEZONE\nTZID:Europe/Paris\nBEGIN:STANDARD\nDTSTART:00000101T000000\n\
         TZOFFSETFROM:+0900\nTZOFFSETTO:+0900\n{}END:STANDARD\nEND:VTIMEZONE\n",
        many(900, |i| format!("RDATE:{}T000000\n", day(i)))
    );
    let years = many(9_999, |i| format!("{i:04}0601T090000,"));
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
            "a definition of another zone and a date in every year",
            event(
                "a",
                &format!("EXDATE;TZID=Europe/Paris:{years}\n"),
                &elsewhere,
            ),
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

/// What an import holds and what it does stay in proportion to the file,
/// whichever two things the file has many of.
#[test]
fn no_file_makes_an_import_hold_or_do_more_than_its_size_allows() {
    for (shape, text) in shapes() {
        assert!((100_000..500_000).contains(&text.len()), "{shape}");
        WORK.with(|work| work.set(0));
        let file = parse(&text).expect("a calendar");
        let mut notices = file.notices;
        for group in group_events(&file.events) {
            match event_to_block(group.event, &group.overrides, None) {
                Ok(mapped) => notices.extend(mapped.notices),
                Err(notice) => notices.push(notice),
            }
        }
        let held: usize = notices
            .iter()
            .map(|n| {
                size_of::<ICalNotice>() + n.detail.len() + n.uid.as_ref().map_or(0, String::len)
            })
            .sum();
        assert!(held < text.len(), "{shape}: {held} bytes held");
        // One walk of the one event's rule, and for each value of the file a
        // notice's length at most.
        let work = WORK.with(Cell::get);
        let most = MAX_PERIODS + 20 * text.len();
        assert!(work <= most, "{shape}: {work} steps, over {most}");
    }
}

#[test]
fn a_long_text_is_cut_at_a_character() {
    assert_eq!(cut("short", 5), "short");
    assert_eq!(cut("shorter", 5), "short…");
    assert_eq!(cut("aéé", 4), "aé…");
}

/// An event says the same thing once and different things up to a limit, and the
/// next event starts afresh.
#[test]
fn an_event_repeats_nothing_and_counts_what_is_past_the_limit() {
    let mut notices = Notices::default();
    for uid in ["one", "two"] {
        notices.open_event();
        for i in 0..MAX_PER_EVENT + 3 {
            for _ in 0..2 {
                notices.push(NoticeCode::BadValue, uid, &format!("value {}", i));
            }
        }
        notices.close_event(uid);
    }
    notices.push(NoticeCode::Skipped, "", "same");
    notices.push(NoticeCode::Skipped, "", "same");
    let all = notices.into_vec();
    assert_eq!(all.len(), 2 * (MAX_PER_EVENT + 1) + 2);
    for (uid, own) in ["one", "two"].iter().zip(all.chunks(MAX_PER_EVENT + 1)) {
        assert!(own.iter().all(|n| n.uid.as_deref() == Some(*uid)));
        assert_eq!(own[0].detail, "value 0");
        assert!(own[MAX_PER_EVENT].detail.starts_with("6 more problems"));
        assert_eq!(own[MAX_PER_EVENT].code, NoticeCode::BadValue);
    }
    assert_eq!(all.last().and_then(|n| n.uid.as_deref()), None);
}

#[test]
fn a_long_uid_is_cut_in_a_notice() {
    let notice = ICalNotice::new(NoticeCode::Skipped, &"u".repeat(1_000), "x");
    assert_eq!(notice.uid.map(|u| u.len()), Some(MAX_QUOTED + "…".len()));
}
