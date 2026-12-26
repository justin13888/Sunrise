//! The `DTSTART` / `DTEND` value grammar: RFC 5545 §3.3.4 `date` and §3.3.5
//! `date-time`, read in the light of their `VALUE` and `TZID` parameters into
//! an [`ICalTime`], and written back out.

use super::lex::param;
use super::zones::{Reading, Zones};
use super::{quoted, ICalTime, NoticeCode, Notices};
use jiff::{
    civil,
    tz::{Offset, TimeZone},
};

/// RFC 5545 §3.3.4 `date`: `date-fullyear date-month date-mday`, which is
/// eight ASCII digits and nothing else.
///
/// This is checked before `strptime` rather than left to it, because `jiff`'s
/// `%Y` implements a *superset* of `date-fullyear`: it takes an optional sign
/// and as few as one digit, and the numeric directives after it skip leading
/// whitespace. So `-202 0302` parses, as the year −202. Nothing in iCalendar
/// can express a year outside `0000`–`9999`, which means [`write_time`] cannot
/// render one back — `strftime`'s `%Y` pads to four *columns* including the
/// sign, so year −202 comes out as `-202` and reads back as `-2020`. Refusing
/// the value here is what keeps `write` a fixed point over `parse`: the
/// parser's output range becomes exactly what the writer can spell.
fn is_ical_date(value: &str) -> bool {
    value.len() == 8 && value.bytes().all(|b| b.is_ascii_digit())
}

/// RFC 5545 §3.3.5 `date-time` with its UTC designator already removed: an
/// [`is_ical_date`] `date`, the literal `T`, and `time-hour time-minute
/// time-second` as six more ASCII digits.
fn is_ical_date_time(value: &str) -> bool {
    let Some((date, time)) = value.split_once('T') else {
        return false;
    };
    is_ical_date(date) && time.len() == 6 && time.bytes().all(|b| b.is_ascii_digit())
}

/// What a property's parameters say of its time value, or of every value in its
/// list: read once, however long the list.
#[derive(Default)]
pub(super) struct TimeParams<'a> {
    /// `VALUE=DATE`.
    date: bool,
    tzid: Option<&'a str>,
}

impl<'a> TimeParams<'a> {
    pub(super) fn of(params: &'a str) -> Self {
        Self {
            date: param(params, "VALUE").is_some_and(|v| v.eq_ignore_ascii_case("DATE")),
            tzid: param(params, "TZID"),
        }
    }
}

/// What has to be said about a `TZID`: its zone did not survive, or it is
/// not the zone the file goes on to define.
pub(super) enum ZoneTrouble {
    /// Nothing usable says what the zone is: read as UTC.
    Unknown,
    /// The file defines it, with rules no known zone follows: read as the
    /// moment those rules give.
    Unnamed,
    /// The file defines it as some other zone: read in the IANA zone it
    /// names, which is this one.
    Contradicted(String),
}

/// Read a `DTSTART` / `DTEND` value in the light of its parameters and of the
/// zones its document defines.
///
/// Returns the value, plus what the caller has to report of its `TZID`, if
/// anything (`docs/09-integrations/icalendar.md` §Edge cases, Time zones).
///
/// The value is held to RFC 5545's grammar exactly (see [`is_ical_date`]);
/// anything else is an `Err`, which the caller turns into a
/// [`super::NoticeCode::BadValue`] rather than dropping in silence.
fn parse_time(
    params: &TimeParams<'_>,
    value: &str,
    zones: &mut Zones,
) -> Result<(ICalTime, Option<ZoneTrouble>), String> {
    let value = value.trim();
    if params.date || is_ical_date(value) {
        // Reached with a non-DATE value only when `VALUE=DATE` claimed one.
        // That parameter states what the value *is*, so a value that is not
        // one is an error rather than a reason to try the DATE-TIME reading.
        if !is_ical_date(value) {
            return Err("not a DATE; RFC 5545 §3.3.4 wants YYYYMMDD".into());
        }
        let date = civil::Date::strptime("%Y%m%d", value).map_err(|e| e.to_string())?;
        return Ok((ICalTime::Date(date), None));
    }
    // RFC 5545 §3.3.5 form 2: one trailing `Z` states UTC. The spec spells it
    // upper case; lower case is accepted because feeds emit it, and `write`
    // normalises it back to `Z` on the first pass.
    let (naked, utc) = match value.strip_suffix(['Z', 'z']) {
        Some(rest) => (rest, true),
        None => (value, false),
    };
    if !is_ical_date_time(naked) {
        return Err(
            "not a DATE-TIME; RFC 5545 §3.3.5 wants YYYYMMDDTHHMMSS with an optional Z".into(),
        );
    }
    let dt = civil::DateTime::strptime("%Y%m%dT%H%M%S", naked).map_err(|e| e.to_string())?;
    if utc {
        // A `Z` value is UTC by definition, so this conversion cannot be
        // ambiguous and needs no fallback.
        let at = dt
            .to_zoned(TimeZone::UTC)
            .map(|z| z.timestamp())
            .map_err(|e| e.to_string())?;
        return Ok((ICalTime::Utc(at), None));
    }
    // No zone at all is a real iCalendar value, not a missing one: it floats
    // with the reader, which is exactly `SunriseTime::Floating`.
    let Some(tzid) = params.tzid else {
        return Ok((ICalTime::Floating(dt), None));
    };
    match zones.resolve(tzid, dt) {
        // Keep the civil time AND the zone, so the value stays "09:00 there"
        // rather than becoming an instant that silently drifts the next time
        // that zone's DST rule changes.
        Reading::Zone(tz) => Ok((ICalTime::Zoned { civil: dt, tz }, None)),
        Reading::Contradicted(tz) => {
            let trouble = ZoneTrouble::Contradicted(tz.clone());
            Ok((ICalTime::Zoned { civil: dt, tz }, Some(trouble)))
        }
        Reading::Moment(at) => Ok((ICalTime::Utc(at), Some(ZoneTrouble::Unnamed))),
        // Spec'd fallback: UTC, and say so.
        Reading::Unknown => {
            let at = dt
                .to_zoned(TimeZone::UTC)
                .map(|z| z.timestamp())
                .map_err(|e| e.to_string())?;
            Ok((ICalTime::Utc(at), Some(ZoneTrouble::Unknown)))
        }
    }
}

/// A `TZOFFSETFROM` / `TZOFFSETTO` value: RFC 5545 §3.3.14 `utc-offset`, a
/// sign and `HHMM` or `HHMMSS`.
pub(super) fn offset_value(value: &str) -> Option<Offset> {
    let (sign, digits) = match value.trim().split_at_checked(1)? {
        ("+", digits) => (1, digits),
        ("-", digits) => (-1, digits),
        _ => return None,
    };
    if !matches!(digits.len(), 4 | 6) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let two = |at: usize| {
        digits
            .get(at..at + 2)
            .map_or(Some(0), |d| d.parse::<i32>().ok())
    };
    let (hours, minutes, seconds) = (two(0)?, two(2)?, two(4)?);
    if minutes > 59 || seconds > 59 {
        return None;
    }
    Offset::from_seconds(sign * (hours * 3600 + minutes * 60 + seconds)).ok()
}

/// The parameters and value to write for one time.
///
/// `%Y` renders four digits for every year iCalendar can express, which is the
/// `0000`–`9999` that [`is_ical_date`] is there to hold [`super::parse`] to.
/// Outside that range there is no conforming spelling to emit and `%Y` falls
/// back to a signed, shorter field, so a [`ICalTime`] built by hand from a
/// proleptic year renders something this module's own parser will not read
/// back.
pub(super) fn write_time(t: &ICalTime) -> (String, String) {
    match t {
        ICalTime::Utc(at) => (String::new(), at.strftime("%Y%m%dT%H%M%SZ").to_string()),
        ICalTime::Zoned { civil, tz } => (
            format!(";TZID={tz}"),
            civil.strftime("%Y%m%dT%H%M%S").to_string(),
        ),
        ICalTime::Floating(civil) => (String::new(), civil.strftime("%Y%m%dT%H%M%S").to_string()),
        ICalTime::Date(d) => (";VALUE=DATE".to_string(), d.strftime("%Y%m%d").to_string()),
    }
}

/// One time value of property `name` in the event `uid`, or `None` with the
/// reason reported. A `TZID` there is something to say about is reported too:
/// of the zone, not of the property, so that an event says it once.
pub(super) fn read_time(
    name: &str,
    params: &TimeParams<'_>,
    value: &str,
    uid: &str,
    zones: &mut Zones,
    notices: &mut Notices,
) -> Option<ICalTime> {
    match parse_time(params, value, zones) {
        Ok((t, trouble)) => {
            if let Some(trouble) = trouble {
                let zone = quoted(params.tzid.unwrap_or_default());
                let (code, detail) = match trouble {
                    ZoneTrouble::Unknown => (
                        NoticeCode::UnknownTimezone,
                        format!(
                            "TZID={zone} is not a known time zone, and the file holds no \
                             definition of it that can be used; its times were read as UTC"
                        ),
                    ),
                    ZoneTrouble::Unnamed => (
                        NoticeCode::UnknownTimezone,
                        format!(
                            "TZID={zone} is a time zone only this file defines; its times were \
                             read as the moments its rules give, and are no longer tied to it"
                        ),
                    ),
                    ZoneTrouble::Contradicted(read_in) => (
                        NoticeCode::ConflictingTimezone,
                        format!(
                            "TZID={zone} is defined in this file with UTC offsets {read_in} does \
                             not keep; its times were read in {read_in}"
                        ),
                    ),
                };
                notices.push(code, uid, &detail);
            }
            Some(t)
        }
        Err(why) => {
            notices.push(
                NoticeCode::BadValue,
                uid,
                &format!("{name}:{} did not parse ({why})", quoted(value)),
            );
            None
        }
    }
}

/// A bare time value with no parameters (an `RRULE`'s `UNTIL`), as
/// `DTSTART` reads one: `…Z` a UTC instant, eight digits a date, otherwise a
/// floating time.
pub(crate) fn parse_bare_time(value: &str) -> Option<ICalTime> {
    parse_time(&TimeParams::default(), value, &mut Zones::default())
        .ok()
        .map(|(t, _)| t)
}

/// The value [`parse_bare_time`] reads back as `t`, for a time with no zone
/// to name: a [`ICalTime::Zoned`] has none, so its caller resolves it to a
/// UTC instant first.
pub(crate) fn bare_time_value(t: &ICalTime) -> String {
    write_time(t).1
}
