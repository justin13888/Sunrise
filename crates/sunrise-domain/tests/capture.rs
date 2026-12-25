//! Capture-parser tests.
//!
//! The governing invariant, asserted throughout: **nothing the user typed is
//! ever silently discarded.** A token either applies to the draft or is
//! reported in `unresolved` *and* left in the title. A capture surface that
//! quietly drops input is worse than one that declines to interpret it.

#![allow(clippy::unwrap_used)]

use jiff::tz::TimeZone;
use jiff::Timestamp;
use sunrise_domain::capture::{
    normalize_title, parse, parse_when, parse_when_time, Capture, NamedRef, Unresolved,
};
use sunrise_domain::SunriseTime;
use sunrise_id::{EntityKind, EntityRef};

/// 2026-08-21 is a Friday. Fixed so weekday arithmetic is checkable by hand.
const NOW: &str = "2026-08-21T12:00:00Z";

fn now() -> Timestamp {
    NOW.parse().unwrap()
}

fn utc() -> TimeZone {
    TimeZone::UTC
}

fn stream_ref(n: u8) -> EntityRef {
    EntityRef::new(EntityKind::Stream, [n; 16])
}

fn ctx_ref(n: u8) -> EntityRef {
    EntityRef::new(EntityKind::Context, [n; 16])
}

fn streams() -> Vec<(EntityRef, &'static str)> {
    vec![
        (stream_ref(1), "travel"),
        (stream_ref(2), "work-acme"),
        (stream_ref(3), "work-beta"),
    ]
}

fn contexts() -> Vec<(EntityRef, &'static str)> {
    vec![(ctx_ref(1), "errands"), (ctx_ref(2), "home")]
}

fn run(input: &str) -> Capture {
    let s = streams();
    let c = contexts();
    let sr: Vec<NamedRef<'_>> = s
        .iter()
        .map(|(id, n)| NamedRef { id: *id, name: n })
        .collect();
    let cr: Vec<NamedRef<'_>> = c
        .iter()
        .map(|(id, n)| NamedRef { id: *id, name: n })
        .collect();
    parse(input, now(), &utc(), &sr, &cr)
}

/// Local civil time of a [`SunriseTime`] in UTC, as `YYYY-MM-DD HH:MM`.
fn civil(t: &SunriseTime) -> String {
    let z = t.to_instant(&utc()).unwrap().to_zoned(utc());
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        z.year(),
        z.month(),
        z.day(),
        z.hour(),
        z.minute()
    )
}

// ---------------------------------------------------------------------------
// The spec's own examples.
// ---------------------------------------------------------------------------

#[test]
fn spec_example_full_annotation() {
    let c = run("Renew passport #travel @errands ^next saturday !1 ~1h");
    assert_eq!(c.draft.title, "Renew passport");
    assert_eq!(c.draft.stream_id, Some(stream_ref(1)));
    assert_eq!(c.draft.contexts, vec![ctx_ref(1)]);
    assert_eq!(c.draft.priority, Some(1));
    assert_eq!(c.draft.estimated_duration_s, Some(3600));
    // Friday 2026-08-21; "next saturday" is the Saturday of the following
    // week, not tomorrow.
    assert_eq!(civil(&c.draft.planned_at.unwrap()), "2026-08-29 00:00");
    assert!(c.unresolved.is_empty(), "{:?}", c.unresolved);
}

#[test]
fn spec_example_plain_text_goes_to_inbox() {
    let c = run("Email Sara about Q3");
    assert_eq!(c.draft.title, "Email Sara about Q3");
    assert_eq!(
        c.draft.stream_id, None,
        "no #stream means Inbox, which the core resolves"
    );
    assert!(c.draft.priority.is_none());
    assert!(c.draft.planned_at.is_none());
    assert!(c.unresolved.is_empty());
}

/// The spec lists `Standup ^weekday 9:30 #work-acme`. "weekday" is a
/// recurrence rule, not a date — it belongs in a Routine's RRULE. Assert we
/// decline to guess rather than silently scheduling something wrong.
#[test]
fn spec_example_weekday_recurrence_is_declined_not_guessed() {
    let c = run("Standup ^weekday 9:30 #work-acme");
    assert_eq!(c.draft.stream_id, Some(stream_ref(2)));
    assert!(
        c.draft.planned_at.is_none(),
        "a recurrence rule must not be silently collapsed to one datetime"
    );
    assert!(c
        .unresolved
        .iter()
        .any(|u| matches!(u, Unresolved::UnparseableDate(_))));
    assert!(
        c.draft.title.contains("weekday"),
        "declined input must survive in the title, got {:?}",
        c.draft.title
    );
}

// ---------------------------------------------------------------------------
// Nothing is silently lost.
// ---------------------------------------------------------------------------

#[test]
fn unknown_stream_is_reported_and_kept_in_title() {
    let c = run("Book flights #nosuchstream");
    assert_eq!(c.draft.stream_id, None);
    assert_eq!(
        c.unresolved,
        vec![Unresolved::UnknownStream("nosuchstream".into())]
    );
    assert_eq!(c.draft.title, "Book flights #nosuchstream");
}

#[test]
fn ambiguous_stream_offers_candidates_and_picks_nothing() {
    let c = run("Sprint planning #work");
    assert_eq!(
        c.draft.stream_id, None,
        "an ambiguous prefix must not pick arbitrarily"
    );
    match &c.unresolved[..] {
        [Unresolved::AmbiguousStream { typed, candidates }] => {
            assert_eq!(typed, "work");
            let mut got = candidates.clone();
            got.sort();
            assert_eq!(got, vec!["work-acme".to_string(), "work-beta".to_string()]);
        }
        other => panic!("expected AmbiguousStream, got {other:?}"),
    }
    assert!(c.draft.title.contains("#work"));
}

#[test]
fn unique_prefix_resolves_but_exact_match_wins() {
    assert_eq!(run("x #trav").draft.stream_id, Some(stream_ref(1)));
    // "work-acme" is both an exact match and a prefix of nothing else.
    assert_eq!(run("x #work-acme").draft.stream_id, Some(stream_ref(2)));
}

#[test]
fn priority_out_of_range_is_reported_not_clamped() {
    for bad in ["!0", "!6", "!99", "!x"] {
        let c = run(&format!("Thing {bad}"));
        assert_eq!(c.draft.priority, None, "{bad} must not set a priority");
        assert!(
            c.draft.title.contains(bad),
            "{bad} must survive in the title"
        );
        assert!(matches!(
            c.unresolved.as_slice(),
            [Unresolved::PriorityOutOfRange(_)]
        ));
    }
}

#[test]
fn every_priority_in_range_is_accepted() {
    for p in 1..=5u8 {
        assert_eq!(run(&format!("t !{p}")).draft.priority, Some(p));
    }
}

// ---------------------------------------------------------------------------
// Durations.
// ---------------------------------------------------------------------------

#[test]
fn duration_forms() {
    let cases = [
        ("~30m", 30 * 60),
        ("~2h", 2 * 3600),
        ("~90", 90 * 60), // bare number means minutes
        ("~1h30m", 3600 + 30 * 60),
        ("~1d", 86_400),
    ];
    for (tok, want) in cases {
        let c = run(&format!("t {tok}"));
        assert_eq!(c.draft.estimated_duration_s, Some(want), "for {tok}");
        assert_eq!(c.draft.title, "t");
    }
}

/// `1h30` is a typo for `1h30m`, not "1h and 30 seconds". Declining is safer
/// than inventing a unit the user did not type.
#[test]
fn duration_trailing_number_without_unit_is_rejected() {
    let c = run("t ~1h30");
    assert_eq!(c.draft.estimated_duration_s, None);
    assert!(matches!(
        c.unresolved.as_slice(),
        [Unresolved::UnparseableDuration(_)]
    ));
    assert!(c.draft.title.contains("~1h30"));
}

/// A duration whose seconds do not fit a `u64` is not a duration. It used to
/// overflow: a panic in a debug build, a wrapped estimate in a release one.
/// `307445734561825861` minutes is the first bare count whose seconds
/// overflow; the second token overflows only when its two parts are added.
#[test]
fn a_duration_too_large_to_hold_is_reported_not_wrapped() {
    for tok in ["~307445734561825861", "~5124095576030431h5124095576030431h"] {
        let c = run(&format!("t {tok}"));
        assert_eq!(c.draft.estimated_duration_s, None, "for {tok}");
        assert!(
            matches!(
                c.unresolved.as_slice(),
                [Unresolved::UnparseableDuration(_)]
            ),
            "for {tok}: {:?}",
            c.unresolved
        );
        assert!(c.draft.title.contains(tok), "for {tok}");
    }
}

// ---------------------------------------------------------------------------
// Dates.
// ---------------------------------------------------------------------------

#[test]
fn date_keywords() {
    // now = Friday 2026-08-21 12:00 UTC
    let cases = [
        ("today", "2026-08-21 00:00"),
        ("tonight", "2026-08-21 20:00"),
        ("tomorrow", "2026-08-22 00:00"),
        ("2026-12-25", "2026-12-25 00:00"),
    ];
    for (input, want) in cases {
        let ts = parse_when(input, now(), &utc()).unwrap_or_else(|| panic!("{input} should parse"));
        assert_eq!(civil(&ts.into()), want, "for {input}");
    }
}

/// A bare weekday is the next such day strictly after today; `next <weekday>`
/// is a further week out. Today is Friday, so "friday" must mean *next*
/// Friday, never today — scheduling something for a moment that has already
/// passed is the failure mode here.
#[test]
fn weekday_arithmetic() {
    let cases = [
        ("saturday", "2026-08-22 00:00"),
        ("sat", "2026-08-22 00:00"),
        ("friday", "2026-08-28 00:00"),
        ("thursday", "2026-08-27 00:00"),
        ("next saturday", "2026-08-29 00:00"),
        ("next friday", "2026-09-04 00:00"),
    ];
    for (input, want) in cases {
        let ts = parse_when(input, now(), &utc()).unwrap_or_else(|| panic!("{input} should parse"));
        assert_eq!(civil(&ts.into()), want, "for {input}");
    }
}

#[test]
fn times_and_meridiem() {
    let cases = [
        ("9am", "2026-08-21 09:00"),
        ("9:30", "2026-08-21 09:30"),
        ("14:00", "2026-08-21 14:00"),
        ("9pm", "2026-08-21 21:00"),
        // The two everyone gets wrong.
        ("12am", "2026-08-21 00:00"),
        ("12pm", "2026-08-21 12:00"),
        ("tomorrow 9am", "2026-08-22 09:00"),
        ("saturday 14:30", "2026-08-22 14:30"),
    ];
    for (input, want) in cases {
        let ts = parse_when(input, now(), &utc()).unwrap_or_else(|| panic!("{input} should parse"));
        assert_eq!(civil(&ts.into()), want, "for {input}");
    }
}

#[test]
fn relative_spans() {
    let cases = [
        ("+3d", "2026-08-24 12:00"),
        ("+2w", "2026-09-04 12:00"),
        ("+6h", "2026-08-21 18:00"),
        ("+90m", "2026-08-21 13:30"),
    ];
    for (input, want) in cases {
        let ts = parse_when(input, now(), &utc()).unwrap_or_else(|| panic!("{input} should parse"));
        assert_eq!(civil(&ts.into()), want, "for {input}");
    }
}

/// A relative span whose unit is a multi-byte character is not a date. It used
/// to panic: the unit was split off one *byte* from the end, which lands
/// inside the character.
#[test]
fn a_relative_span_with_a_non_ascii_unit_is_not_a_date() {
    for bad in ["+3\u{e9}", "+3\u{65e5}", "+\u{e9}", "+\u{1f600}"] {
        assert!(parse_when(bad, now(), &utc()).is_none(), "{bad:?}");
        assert!(parse_when_time(bad, now(), &utc()).is_none(), "{bad:?}");
    }
}

/// The capture line keeps such a token in the title and reports it, the same
/// as any other date it cannot read.
#[test]
fn a_capture_token_with_a_non_ascii_unit_is_reported_not_a_crash() {
    let c = run("Call mum ^+3\u{e9}");
    assert_eq!(c.draft.planned_at, None);
    assert!(c.draft.title.contains("^+3\u{e9}"), "{:?}", c.draft.title);
    assert!(c
        .unresolved
        .iter()
        .any(|u| matches!(u, Unresolved::UnparseableDate(_))));
}

#[test]
fn unparseable_dates_return_none_rather_than_guessing() {
    for bad in [
        "sometime",
        "the day after the thing",
        "2026-13-45",
        "next",
        "25:00",
        "",
    ] {
        assert!(
            parse_when(bad, now(), &utc()).is_none(),
            "{bad:?} must not parse"
        );
    }
}

/// Scheduling across a DST spring-forward must land on a real instant. In
/// `America/New_York`, 2026-03-08 02:30 does not exist; the compatible reading
/// moves forward rather than failing or silently producing 01:30.
#[test]
fn dst_gap_is_resolved_compatibly() {
    let tz = TimeZone::get("America/New_York").unwrap();
    let base: Timestamp = "2026-03-07T12:00:00Z".parse().unwrap();
    let ts = parse_when("2026-03-08 02:30", base, &tz).expect("must resolve inside a DST gap");
    let z = ts.to_zoned(tz);
    assert_eq!(z.day(), 8);
    assert_eq!(
        (z.hour(), z.minute()),
        (3, 30),
        "a nonexistent civil time must shift forward, not silently back"
    );
}

#[test]
fn due_token_sets_due_not_scheduled() {
    let c = run("File taxes *due:2026-04-15*");
    assert_eq!(civil(&c.draft.hard_due_at.unwrap()), "2026-04-15 00:00");
    assert!(c.draft.planned_at.is_none());
    assert_eq!(c.draft.title, "File taxes");
}

// ---------------------------------------------------------------------------
// Structure and invariants.
// ---------------------------------------------------------------------------

#[test]
fn multiple_contexts_accumulate_but_last_stream_wins() {
    let c = run("t @errands @home #travel #work-acme");
    assert_eq!(c.draft.contexts, vec![ctx_ref(1), ctx_ref(2)]);
    assert_eq!(
        c.draft.stream_id,
        Some(stream_ref(2)),
        "a task has exactly one stream, so the last one typed wins"
    );
}

#[test]
fn annotations_anywhere_in_the_line() {
    let a = run("#travel !2 Book flights ~30m");
    assert_eq!(a.draft.title, "Book flights");
    assert_eq!(a.draft.stream_id, Some(stream_ref(1)));
    assert_eq!(a.draft.priority, Some(2));
    assert_eq!(a.draft.estimated_duration_s, Some(30 * 60));
}

#[test]
fn bare_sigils_are_title_text() {
    // "#", "@" alone, and an email address, must not be eaten as annotations.
    let c = run("email me @ # sara@example.com");
    assert!(c.draft.title.contains("sara@example.com"));
    assert!(c.draft.title.contains('#'));
    assert_eq!(c.draft.contexts, vec![], "{:?}", c.draft.contexts);
}

#[test]
fn whitespace_is_collapsed_in_the_title() {
    assert_eq!(run("  a   b \t c  ").draft.title, "a b c");
}

#[test]
fn empty_input_yields_empty_title_for_live_preview() {
    // Deliberately not an error: the parser runs on every keystroke, and
    // validation is the caller's job at commit time.
    let c = run("   ");
    assert_eq!(c.draft.title, "");
    assert!(c.unresolved.is_empty());
    assert!(
        c.draft.validate(&utc()).is_err(),
        "an empty title must not commit"
    );
}

#[test]
fn parse_is_deterministic() {
    let input = "Renew passport #travel @errands ^next saturday !1 ~1h";
    let a = run(input);
    let b = run(input);
    assert_eq!(a.draft.title, b.draft.title);
    assert_eq!(a.draft.stream_id, b.draft.stream_id);
    assert_eq!(a.draft.planned_at, b.draft.planned_at);
    assert_eq!(a.draft.priority, b.draft.priority);
    assert_eq!(a.unresolved, b.unresolved);
}

#[test]
fn parsed_drafts_pass_domain_validation() {
    let c = run("Renew passport #travel @errands ^next saturday !1 ~1h");
    c.draft
        .validate(&utc())
        .expect("a fully-annotated parse must produce a valid draft");
}

// ---------------------------------------------------------------------------
// Which kind of time each phrase class writes (docs/10-cross-cutting/time.md §1).
// ---------------------------------------------------------------------------

/// The kind `parse_when_time` gives `input`, and the value it holds.
fn kind_of(input: &str) -> SunriseTime {
    parse_when_time(input, now(), &utc()).unwrap_or_else(|| panic!("{input} should parse"))
}

/// A date with no time is a whole day: "friday" is not 00:00 UTC Friday,
/// which west of UTC is Thursday evening.
#[test]
fn a_date_phrase_is_all_day() {
    use jiff::civil::date;
    for (input, want) in [
        ("today", date(2026, 8, 21)),
        ("tomorrow", date(2026, 8, 22)),
        ("friday", date(2026, 8, 28)),
        ("next saturday", date(2026, 8, 29)),
        ("2026-12-25", date(2026, 12, 25)),
    ] {
        assert_eq!(kind_of(input), SunriseTime::all_day(want), "for {input}");
    }
}

/// A wall-clock time, with or without a date, floats: "at 9" is 09:00
/// wherever the user is when it comes round.
#[test]
fn a_wall_clock_phrase_is_floating() {
    use jiff::civil::date;
    for (input, want) in [
        ("9am", date(2026, 8, 21).at(9, 0, 0, 0)),
        ("14:00", date(2026, 8, 21).at(14, 0, 0, 0)),
        ("tonight", date(2026, 8, 21).at(20, 0, 0, 0)),
        ("tomorrow 9am", date(2026, 8, 22).at(9, 0, 0, 0)),
        ("saturday 14:30", date(2026, 8, 22).at(14, 30, 0, 0)),
        ("2026-03-08 02:30", date(2026, 3, 8).at(2, 30, 0, 0)),
    ] {
        assert_eq!(kind_of(input), SunriseTime::floating(want), "for {input}");
    }
}

/// A relative offset is a point on the timeline counted from now.
#[test]
fn a_relative_phrase_is_an_instant() {
    for (input, want) in [
        ("+6h", "2026-08-21T18:00:00Z"),
        ("+90m", "2026-08-21T13:30:00Z"),
        ("+3d", "2026-08-24T12:00:00Z"),
    ] {
        assert_eq!(
            kind_of(input),
            SunriseTime::instant(want.parse().unwrap()),
            "for {input}"
        );
    }
}

/// A floating capture keeps its wall-clock time when the reader moves: the
/// whole reason it is not an instant.
#[test]
fn a_captured_time_follows_the_reader() {
    let c = run("Call mum ^tomorrow 9am");
    let at = c.draft.planned_at.expect("scheduled");
    for zone in ["America/New_York", "Asia/Kolkata", "Pacific/Kiritimati"] {
        let tz = TimeZone::get(zone).unwrap();
        let z = at.to_instant(&tz).unwrap().to_zoned(tz);
        assert_eq!((z.hour(), z.minute()), (9, 0), "in {zone}");
    }
    let due = run("File taxes *due:friday*")
        .draft
        .hard_due_at
        .expect("due");
    assert!(due.is_all_day());
}

/// `*target:when*` is the soft deadline, apart from the hard one, and an
/// unreadable one stays in the title.
#[test]
fn a_target_is_captured_apart_from_the_hard_deadline() {
    let c = run("File taxes *target:friday* *due:2026-04-15*");
    assert!(c
        .draft
        .target_at
        .as_ref()
        .is_some_and(SunriseTime::is_all_day));
    assert!(c.draft.hard_due_at.is_some());
    assert_ne!(c.draft.target_at, c.draft.hard_due_at);
    assert_eq!(c.draft.title, "File taxes");
    let bad = run("File taxes *target:someday-ish*");
    assert!(bad.draft.target_at.is_none());
    assert!(bad.draft.title.contains("*target:someday-ish*"));
}

// ---------------------------------------------------------------------------
// Dedup key.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Clock conversion.
// ---------------------------------------------------------------------------

/// `epoch_ms::from_u64` promises in prose to saturate to the epoch rather than fail, and
/// nothing held it to that. An out-of-range clock reading must not stop the
/// capture surface accepting input — a device with a wrong clock still needs
/// to be able to write things down.
#[test]
fn epoch_ms_converts_a_normal_reading_and_saturates_an_impossible_one() {
    // The ordinary case, which is what makes the two below meaningful.
    assert_eq!(
        sunrise_domain::epoch_ms::from_u64(1_772_000_000_000),
        Timestamp::from_millisecond(1_772_000_000_000).unwrap()
    );
    assert_eq!(
        sunrise_domain::epoch_ms::from_u64(1_772_000_000_000).as_millisecond(),
        1_772_000_000_000
    );

    // Past `i64`: the conversion itself fails.
    assert_eq!(
        sunrise_domain::epoch_ms::from_u64(u64::MAX),
        Timestamp::UNIX_EPOCH,
        "an unreadable clock is not a reason to refuse input"
    );
    // Inside `i64` but outside the instants jiff represents: the second
    // fallible step, which a test of `u64::MAX` alone would not reach.
    assert_eq!(
        sunrise_domain::epoch_ms::from_u64(u64::try_from(i64::MAX).unwrap()),
        Timestamp::UNIX_EPOCH
    );

    // The epoch itself is a real reading, not a sentinel — it round-trips as
    // itself, which is what makes the saturation indistinguishable from it and
    // is worth writing down.
    assert_eq!(sunrise_domain::epoch_ms::from_u64(0), Timestamp::UNIX_EPOCH);
    assert_eq!(sunrise_domain::epoch_ms::from_u64(0).as_millisecond(), 0);
}

#[test]
fn normalize_title_matches_the_spec() {
    assert_eq!(normalize_title("  Buy   MILK \t now "), "buy milk now");
    assert_eq!(normalize_title("Buy milk now"), "buy milk now");
    assert_eq!(normalize_title(""), "");
    assert_eq!(
        normalize_title("Buy Milk"),
        normalize_title("buy    milk"),
        "the dedup key must collapse case and spacing"
    );
}

/// Every spelling of every weekday, from the Friday `NOW` is.
#[test]
fn every_weekday_spelling_names_its_day() {
    let cases: [(&[&str], &str); 7] = [
        (&["sat", "saturday"], "2026-08-22 00:00"),
        (&["sun", "sunday"], "2026-08-23 00:00"),
        (&["mon", "monday"], "2026-08-24 00:00"),
        (&["tue", "tues", "tuesday"], "2026-08-25 00:00"),
        (&["wed", "weds", "wednesday"], "2026-08-26 00:00"),
        (&["thu", "thur", "thurs", "thursday"], "2026-08-27 00:00"),
        (&["fri", "friday"], "2026-08-28 00:00"),
    ];
    for (spellings, want) in cases {
        for input in spellings {
            let ts =
                parse_when(input, now(), &utc()).unwrap_or_else(|| panic!("{input} should parse"));
            assert_eq!(civil(&ts.into()), want, "for {input}");
        }
    }
}

#[test]
fn every_energy_word_parses_to_its_level() {
    use sunrise_domain::capture::parse_energy;
    use sunrise_domain::Energy;
    for (word, level) in [
        ("low", Some(Energy::Low)),
        ("med", Some(Energy::Med)),
        ("medium", Some(Energy::Med)),
        ("high", Some(Energy::High)),
        ("extreme", None),
    ] {
        assert_eq!(parse_energy(word), level, "{word}");
    }
}
