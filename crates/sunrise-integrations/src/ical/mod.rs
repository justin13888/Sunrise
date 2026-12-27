//! iCalendar (RFC 5545) reading and writing.
//!
//! This module is the **syntax** layer only: it turns `.ics` text into
//! [`ICalEvent`] values and back, and knows nothing about the vault. The
//! domain mapping lives in [`crate::ical_map`] and the vault driver in
//! [`crate::ical_vault`], so the parser stays testable with no `Core`, no
//! clock and no storage.
//!
//! # What is read
//!
//! * `VEVENT`: `UID`, `SUMMARY`, `DTSTART`, `DTEND`, `DURATION`,
//!   `DESCRIPTION`, `LOCATION`, `RRULE`, `EXDATE` (every value of every
//!   line) and `RECURRENCE-ID`.
//! * `DTSTART` / `DTEND` / `EXDATE` / `RECURRENCE-ID` keep the distinction
//!   RFC 5545 draws between a UTC
//!   instant (`…Z`), a time in a named zone (`TZID=`), a floating local time,
//!   and a whole date (`VALUE=DATE`) — see [`ICalTime`]. Collapsing those four
//!   to one instant is the classic calendar-import bug, and
//!   [`sunrise_domain::SunriseTime`] models exactly the same four cases, so
//!   the distinction survives all the way into the vault.
//! * A `TZID` against the bundled IANA database, then as a Windows zone name,
//!   then by the document's own `VTIMEZONE` — see `zones`. A name wins over
//!   a `VTIMEZONE` that contradicts it, and the contradiction is reported.
//! * Line unfolding (RFC 5545 §3.1) and `\\`-escapes (§3.3.11), both
//!   directions, and CRLF or LF line endings on input.
//!
//! `RRULE` is read here and written back out verbatim, so an `.ics` that
//! round-trips through this module keeps its recurrence rule whatever it
//! says. Whether the rule is one a Block can hold is decided one layer up,
//! in [`crate::ical_map`], which also pairs each `RECURRENCE-ID` override
//! with the event of its `UID`: this layer keeps every `VEVENT` it reads as
//! its own [`ICalEvent`], in file order. Syntax and domain are separate
//! questions, and this list answers the first one.
//!
//! # What is not read — and is reported rather than dropped
//!
//! Everything else produces an [`ICalNotice`]. The caller is expected to show
//! them: `docs/09-integrations/icalendar.md` requires that lossy imports are
//! "detected and surfaced", and a parser that drops what it does not model
//! without saying so is how a user discovers, weeks later, that half their
//! calendar is missing.
//!
//! Specifically unmodelled: `VTODO`, `VJOURNAL`, `VFREEBUSY`, `VALARM`,
//! `RDATE`, `ATTACH`, `ATTENDEE`, `ORGANIZER`, `CATEGORIES`, `GEO`, `URL`,
//! and any `X-` property. A
//! `RECURRENCE-ID` carrying `RANGE=THISANDFUTURE` is read as an override of
//! its one occurrence, and the range is reported.
//!
//! `RRULE`, `EXDATE` and `RECURRENCE-ID` are deliberately absent from that
//! list — they are read (see above), and a notice a user sees for one comes
//! from [`crate::ical_map`], not from here.
//!
//! Seven properties are dropped **silently**, listed in [`BOOKKEEPING`]: they
//! are iCalendar's own record-keeping, carry no user content, and Sunrise is
//! not a CalDAV store that has to preserve them byte-for-byte. The one
//! exception is `STATUS:CANCELLED`, read onto [`ICalEvent::cancelled`]: on an
//! override it cancels an occurrence, which is content.
//!
//! # Layout
//!
//! This file holds the component parser and writer. The content-line lexer
//! (unfolding, folding, property splitting, TEXT escaping) is `lex`, the
//! `DTSTART` / `DTEND` value grammar is `time`, what a `TZID` names is `zones`,
//! and `windows` is the table of Windows zone names it looks in. `bounds`
//! keeps what a file makes this module hold and do in proportion to its size.

mod bounds;
mod lex;
mod time;
mod windows;
mod zones;

use crate::IntegrationError;
pub(crate) use bounds::{count_work, quoted, EventNotices, Notices};
use jiff::{civil, Timestamp};
use lex::{escape, param, push_line, split_property, unescape, unfold_lines};
pub(crate) use time::{bare_time_value, parse_bare_time};
use time::{read_time, write_time, TimeParams};
use zones::Zones;

/// The largest document [`parse`] reads, in bytes: 32 MiB, about a hundred
/// thousand events.
///
/// Parsing holds several copies of the text, so a file far past any real
/// calendar would take the memory of the process with it. A caller that reads
/// a file or a pipe stops there too, rather than reading it whole to be told.
pub const MAX_DOCUMENT_BYTES: usize = 32 * 1024 * 1024;

/// Properties that exist to bookkeep an iCalendar object rather than to carry
/// anything a user typed. Dropped without a notice, except that
/// `STATUS:CANCELLED` sets [`ICalEvent::cancelled`].
pub const BOOKKEEPING: &[&str] = &[
    "DTSTAMP",
    "SEQUENCE",
    "CREATED",
    "LAST-MODIFIED",
    "TRANSP",
    "CLASS",
    "STATUS",
];

/// Components this build reads. Anything else is reported and skipped.
const READ_COMPONENTS: &[&str] = &["VCALENDAR", "VEVENT"];

/// A `DTSTART` / `DTEND` value together with what its parameters say it *is*.
///
/// The four cases are RFC 5545's, and they are also
/// [`sunrise_domain::SunriseTime`]'s — which is why an imported calendar keeps
/// meaning what it said. "09:00 in `America/New_York`" is not the same
/// commitment as the instant it happens to resolve to today, and a whole date
/// is not midnight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ICalTime {
    /// `20260301T140000Z` — a fixed instant, stated in UTC.
    Utc(Timestamp),
    /// `TZID=America/New_York:20260301T090000` — civil time in a named zone.
    Zoned {
        /// The wall-clock value.
        civil: civil::DateTime,
        /// The IANA zone name as written in the file.
        tz: String,
    },
    /// `20260301T090000` with no `Z` and no `TZID` — a floating local time.
    Floating(civil::DateTime),
    /// `VALUE=DATE:20260301` — a whole date, no time of day.
    Date(civil::Date),
}

/// One `VEVENT`, in the file's own vocabulary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ICalEvent {
    /// `UID` — required; an event without one is skipped.
    pub uid: String,
    /// `SUMMARY` — display title.
    pub summary: Option<String>,
    /// `DTSTART`.
    pub dtstart: Option<ICalTime>,
    /// `DTEND`.
    pub dtend: Option<ICalTime>,
    /// `DURATION`, verbatim (an ISO 8601 duration). Mutually exclusive with
    /// `DTEND` per RFC 5545 §3.6.1; when a file states both, `DTEND` wins and
    /// the duration is reported.
    pub duration: Option<String>,
    /// `DESCRIPTION` — long-form text.
    pub description: Option<String>,
    /// `LOCATION`.
    pub location: Option<String>,
    /// `RRULE`, verbatim.
    pub rrule: Option<String>,
    /// `EXDATE`: every excluded occurrence start, from every `EXDATE` line,
    /// in file order.
    pub exdates: Vec<ICalTime>,
    /// `RECURRENCE-ID`: on an override, the start of the occurrence of the
    /// recurring event with the same `UID` that this event replaces.
    pub recurrence_id: Option<ICalTime>,
    /// `STATUS:CANCELLED`. On an override it cancels the occurrence its
    /// `RECURRENCE-ID` names; any other `STATUS` value is bookkeeping.
    pub cancelled: bool,
}

impl ICalEvent {
    /// A minimal event: everything but the id left empty.
    #[must_use]
    pub fn new(uid: impl Into<String>) -> Self {
        Self {
            uid: uid.into(),
            summary: None,
            dtstart: None,
            dtend: None,
            duration: None,
            description: None,
            location: None,
            rrule: None,
            exdates: Vec::new(),
            recurrence_id: None,
            cancelled: false,
        }
    }
}

/// Why something in the file did not make it through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NoticeCode {
    /// A whole component this build does not model (`VTODO`, `VALARM`, …).
    UnsupportedComponent,
    /// A property carrying user content that the Block schema cannot hold.
    UnmappedProperty,
    /// A `TZID` whose zone was lost: one nothing says the rules of, read as
    /// UTC, or one only the file defines, read as the moment it gives.
    UnknownTimezone,
    /// A `TZID` naming a zone the file's own `VTIMEZONE` contradicts, read in
    /// the zone it names.
    ConflictingTimezone,
    /// A value that did not parse as the type its property requires.
    BadValue,
    /// The whole item was dropped.
    Skipped,
}

impl NoticeCode {
    /// Stable machine-readable label, for logs and for the FFI seam.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnsupportedComponent => "unsupported_component",
            Self::UnmappedProperty => "unmapped_property",
            Self::UnknownTimezone => "unknown_timezone",
            Self::ConflictingTimezone => "conflicting_timezone",
            Self::BadValue => "bad_value",
            Self::Skipped => "skipped",
        }
    }
}

/// One thing the caller has to be told about, rather than have silently
/// dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ICalNotice {
    /// What kind of loss this is.
    pub code: NoticeCode,
    /// The `UID` of the event it happened in, when it happened inside one,
    /// cut short when it is long.
    pub uid: Option<String>,
    /// Human-readable detail: the property or component name, and why.
    pub detail: String,
}

/// A parsed document: what was understood, and what was not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Calendar {
    /// One entry per readable `VEVENT`, in file order.
    pub events: Vec<ICalEvent>,
    /// Everything the parse could not carry. An event says a thing once,
    /// however many of its values it is true of, and past fifty different
    /// things of one kind says how many more there are. The file has limits
    /// of its own, whose counts name no event (`bounds.rs`).
    pub notices: Vec<ICalNotice>,
}

/// Parse an iCalendar document.
///
/// # Errors
///
/// [`IntegrationError::Decode`] when the input contains no `VCALENDAR` at all
/// — that is a file that is not iCalendar, which is worth failing on rather
/// than reporting as an import of zero events — and
/// [`IntegrationError::TooLarge`] past [`MAX_DOCUMENT_BYTES`].
pub fn parse(input: &str) -> Result<Calendar, IntegrationError> {
    let mut notices = Notices::default();
    let events = read(input, &mut notices)?;
    Ok(Calendar {
        events,
        notices: notices.into_vec(),
    })
}

/// The events of an iCalendar document, as [`parse`] reads them, with what it
/// could not carry added to `notices`.
pub(crate) fn read(input: &str, notices: &mut Notices) -> Result<Vec<ICalEvent>, IntegrationError> {
    if input.len() > MAX_DOCUMENT_BYTES {
        return Err(IntegrationError::TooLarge {
            limit: MAX_DOCUMENT_BYTES,
        });
    }
    // A byte-order mark, which some Windows exporters write, is not part of
    // the first line.
    let lines = unfold_lines(input.strip_prefix('\u{feff}').unwrap_or(input));
    let mut zones = Zones::read(&lines);
    let mut events = Vec::new();
    let mut saw_calendar = false;
    // Component names, outermost first. The stack is what distinguishes a
    // `DTSTART` in a VEVENT from one in a VTIMEZONE's DAYLIGHT sub-component.
    let mut stack: Vec<String> = Vec::new();
    let mut current: Option<(ICalEvent, EventNotices)> = None;

    for raw in lines {
        let line = raw.trim_end();
        if line.is_empty() {
            continue;
        }
        let (name, params, value) = split_property(line);
        let upper = name.to_ascii_uppercase();

        if upper == "BEGIN" {
            let comp = value.trim().to_ascii_uppercase();
            if comp == "VCALENDAR" {
                saw_calendar = true;
            }
            if comp == "VEVENT" && stack.last().map(String::as_str) == Some("VCALENDAR") {
                let unnamed = ICalEvent::new(String::new());
                if let Some((ev, own)) = current.replace((unnamed, EventNotices::default())) {
                    notices.of_event(&ev.uid, own);
                }
            } else if !READ_COMPONENTS.contains(&comp.as_str())
                // Already read, by `Zones::read`.
                && comp != "VTIMEZONE"
                && !inside_unread(&stack)
            {
                let code = NoticeCode::UnsupportedComponent;
                let detail = format!("{} is not modelled and was skipped", quoted(&comp));
                match current.as_mut() {
                    Some((_, own)) => own.push(code, &detail),
                    None => notices.push(code, &detail),
                }
            }
            stack.push(comp);
            continue;
        }
        if upper == "END" {
            let comp = value.trim().to_ascii_uppercase();
            if comp == "VEVENT" {
                if let Some((ev, own)) = current.take() {
                    notices.of_event(&ev.uid, own);
                    if ev.uid.is_empty() {
                        notices.push(
                            NoticeCode::Skipped,
                            "a VEVENT with no UID has no stable identity and was skipped",
                        );
                    } else {
                        events.push(ev);
                    }
                }
            }
            stack.pop();
            continue;
        }

        // Inside something we do not read here (VALARM, VTODO, …). The
        // component itself was already reported; its properties are not
        // reported one by one, which would bury the notice that matters.
        if inside_unread(&stack) {
            continue;
        }
        let Some((ev, own)) = current.as_mut() else {
            // A property directly under VCALENDAR (PRODID, VERSION, CALSCALE,
            // METHOD). Calendar-level bookkeeping; nothing to carry.
            continue;
        };

        read_event_property(ev, &upper, params, value, &mut zones, own);
    }

    // A file cut short ends inside an event.
    if let Some((ev, own)) = current {
        notices.of_event(&ev.uid, own);
    }
    if !saw_calendar {
        return Err(IntegrationError::Decode(
            "no BEGIN:VCALENDAR — this is not an iCalendar document".into(),
        ));
    }
    Ok(events)
}

/// Fold one property of an open `VEVENT` into it, or report why it could not
/// be.
///
/// `name` arrives upper-cased. Anything not named here and not in
/// [`BOOKKEEPING`] is reported: an unknown property is exactly the case where
/// silence would lose content nobody knew was there.
fn read_event_property(
    ev: &mut ICalEvent,
    name: &str,
    params: &str,
    value: &str,
    zones: &mut Zones,
    notices: &mut EventNotices,
) {
    let time = |zones: &mut Zones, notices: &mut EventNotices| {
        read_time(name, &TimeParams::of(params), value, zones, notices)
    };
    match name {
        "UID" => ev.uid = unescape(value),
        "SUMMARY" => ev.summary = Some(unescape(value)),
        "DESCRIPTION" => ev.description = Some(unescape(value)),
        "LOCATION" => ev.location = Some(unescape(value)),
        "DURATION" => ev.duration = Some(value.trim().to_string()),
        "RRULE" => ev.rrule = Some(value.trim().to_string()),
        "DTSTART" => ev.dtstart = time(zones, notices),
        "DTEND" => ev.dtend = time(zones, notices),
        // A list: one line may carry several values, and a file may carry
        // several lines.
        "EXDATE" => {
            let params = TimeParams::of(params);
            for one in value.split(',').filter(|v| !v.trim().is_empty()) {
                if let Some(t) = read_time(name, &params, one, zones, notices) {
                    ev.exdates.push(t);
                }
            }
        }
        "RECURRENCE-ID" => {
            if param(params, "RANGE").is_some() {
                notices.push(
                    NoticeCode::UnmappedProperty,
                    &format!(
                        "RECURRENCE-ID:{} has a RANGE, which is not modelled; the override \
                         applies to that one occurrence only",
                        quoted(value)
                    ),
                );
            }
            ev.recurrence_id = time(zones, notices);
        }
        // The one `STATUS` value that says something about the event rather
        // than about its bookkeeping: an override cancelling its occurrence.
        "STATUS" => ev.cancelled = value.trim().eq_ignore_ascii_case("CANCELLED"),
        other if BOOKKEEPING.contains(&other) => {}
        other => notices.push(
            NoticeCode::UnmappedProperty,
            &format!(
                "{} is not carried by a Block and was dropped",
                quoted(other)
            ),
        ),
    }
}

/// Render events as an iCalendar document, CRLF-terminated and folded.
#[must_use]
pub fn write(events: &[ICalEvent]) -> String {
    let mut out = String::with_capacity(events.len() * 256);
    push_line(&mut out, "BEGIN", "", "VCALENDAR");
    push_line(&mut out, "VERSION", "", "2.0");
    push_line(&mut out, "PRODID", "", "-//Sunrise//Sunrise v1//EN");
    // Required by RFC 5545 §3.7.1 when absent-means-Gregorian is not assumed;
    // stated so that strict readers (Outlook) do not guess.
    push_line(&mut out, "CALSCALE", "", "GREGORIAN");
    for e in events {
        push_line(&mut out, "BEGIN", "", "VEVENT");
        push_line(&mut out, "UID", "", &escape(&e.uid));
        if let Some(t) = &e.recurrence_id {
            let (params, value) = write_time(t);
            push_line(&mut out, "RECURRENCE-ID", &params, &value);
        }
        if let Some(s) = &e.summary {
            push_line(&mut out, "SUMMARY", "", &escape(s));
        }
        if let Some(t) = &e.dtstart {
            let (params, value) = write_time(t);
            push_line(&mut out, "DTSTART", &params, &value);
        }
        if let Some(t) = &e.dtend {
            let (params, value) = write_time(t);
            push_line(&mut out, "DTEND", &params, &value);
        }
        if let Some(d) = &e.duration {
            push_line(&mut out, "DURATION", "", d);
        }
        if let Some(s) = &e.description {
            push_line(&mut out, "DESCRIPTION", "", &escape(s));
        }
        if let Some(s) = &e.location {
            push_line(&mut out, "LOCATION", "", &escape(s));
        }
        if let Some(r) = &e.rrule {
            push_line(&mut out, "RRULE", "", r);
        }
        // One line per value: each may name its own zone.
        for t in &e.exdates {
            let (params, value) = write_time(t);
            push_line(&mut out, "EXDATE", &params, &value);
        }
        if e.cancelled {
            push_line(&mut out, "STATUS", "", "CANCELLED");
        }
        push_line(&mut out, "END", "", "VEVENT");
    }
    push_line(&mut out, "END", "", "VCALENDAR");
    out
}

/// Whether the innermost open component is one this build does not read.
///
/// Checks the innermost only: a `VALARM` inside a `VEVENT` makes the alarm's
/// properties unread while the event around it stays readable once the alarm
/// closes.
fn inside_unread(stack: &[String]) -> bool {
    stack
        .last()
        .is_some_and(|c| !READ_COMPONENTS.contains(&c.as_str()))
}

#[cfg(test)]
mod tests;
