//! What a `TZID` names: an IANA zone, a zone some other vocabulary has a name
//! for, or one only the file itself defines in a `VTIMEZONE` (RFC 5545 §3.6.5).

use super::lex::{param, split_property, unescape};
use super::time::{offset_value, parse_bare_time};
use super::windows::{self, ZONES};
use super::{count_work, ICalTime};
use jiff::civil::{Date, DateTime, Weekday};
use jiff::tz::{Offset, TimeZone};
use jiff::{SignedDuration, Timestamp};
use std::cmp::Reverse;
use std::collections::HashMap;

/// The most changes of offset one `VTIMEZONE` may list, a rule counting as 20. A full
/// history of the busiest IANA zone is under 300; a definition past this is
/// not a zone, and is read as one the file did not define.
const MAX_LISTED_ONSETS: usize = 1_000;

/// How many times one document may have a definition of its own compared with
/// every known zone. A real file defines a handful of zones.
const MAX_MATCHES: usize = 64;

/// How many times one document may have a definition of its own compared with
/// the zone it is named for. Past this, the name is kept and nothing is said:
/// a real file has a few zones, and a few old years in each.
const MAX_JUDGED: usize = 256;

/// The longest `TZID` that is looked up, in bytes. No real name is near it, and
/// one is looked up again for every date it is given to.
const MAX_TZID: usize = 255;

/// How many changes of a known zone's offset are looked at, from 1970 on:
/// past every one a database lists, and into the rule that repeats after them.
const MAX_CHANGES: usize = 400;

/// How many years of a rule's onsets [`Observance::ruled_onsets`] looks at.
const RULED_YEARS: usize = 3;

/// What a `TZID` means for one wall-clock time.
pub(super) enum Reading {
    /// A zone the bundled database knows, by its IANA name.
    Zone(String),
    /// The same, beside a definition in the file that is some other zone's
    /// ([`Definition::contradicts`]). The name still decides.
    Contradicted(String),
    /// The moment the file's own definition gives. The zone itself has no
    /// name anything else would know.
    Moment(Timestamp),
    /// Nothing says what it is.
    Unknown,
}

/// The zones one document defines, and what each has been found to be.
#[derive(Default)]
pub(super) struct Zones {
    defined: HashMap<String, Definition>,
    /// Per zone and year of the time being read: the known zone that keeps
    /// the same clock.
    matched: HashMap<(String, i16), Option<&'static str>>,
    /// Per zone and year of the time being read: whether the file's
    /// definition keeps an offset the zone it is named for never has.
    foreign: HashMap<(String, i16), bool>,
}

impl Zones {
    /// Every `VTIMEZONE` of a document, wherever it stands: RFC 5545 does not
    /// put a definition before the events that use it.
    pub(super) fn read(lines: &[String]) -> Self {
        let mut defined = HashMap::new();
        let mut open: Option<OpenZone> = None;
        for line in lines {
            let (name, params, value) = split_property(line.trim_end());
            let value = value.trim();
            let Some(zone) = open.as_mut() else {
                if name.eq_ignore_ascii_case("BEGIN") && value.eq_ignore_ascii_case("VTIMEZONE") {
                    open = Some(OpenZone::default());
                }
                continue;
            };
            let name = name.to_ascii_uppercase();
            if name == "END" && value.eq_ignore_ascii_case("VTIMEZONE") {
                if let Some((id, definition)) = open.take().and_then(OpenZone::close) {
                    defined.entry(id).or_insert(definition);
                }
                continue;
            }
            zone.property(&name, params, value);
        }
        Self {
            defined,
            matched: HashMap::new(),
            foreign: HashMap::new(),
        }
    }

    /// What `tzid` means for the wall-clock time `at`.
    ///
    /// A name a database knows wins over the file's definition of it: the
    /// definition is a copy, usually of one year's rules, and the zone's own
    /// history and future are in the database. Where the two are plainly
    /// different zones, the reading says so.
    pub(super) fn resolve(&mut self, tzid: &str, at: DateTime) -> Reading {
        if tzid.len() > MAX_TZID {
            return Reading::Unknown;
        }
        count_work(tzid.len());
        let defined = self.defined.get(tzid);
        let named = known_name(tzid).or_else(|| defined?.location.clone());
        if let Some(name) = named {
            let contradicted = defined.is_some_and(|definition| {
                let key = (tzid.to_string(), at.year());
                definition.reads_apart(&name, at)
                    && match self.foreign.get(&key) {
                        Some(found) => *found,
                        None if self.foreign.len() >= MAX_JUDGED => false,
                        None => {
                            let found = definition.contradicts(&name, at.year());
                            self.foreign.insert(key, found);
                            found
                        }
                    }
            });
            return if contradicted {
                Reading::Contradicted(name)
            } else {
                Reading::Zone(name)
            };
        }
        let Some(definition) = defined else {
            return Reading::Unknown;
        };
        let key = (tzid.to_string(), at.year());
        let matched = match self.matched.get(&key) {
            Some(found) => *found,
            None if self.matched.len() >= MAX_MATCHES => None,
            None => {
                let found = definition.known_zone(at.year());
                self.matched.insert(key, found);
                found
            }
        };
        if let Some(name) = matched {
            return Reading::Zone(name.to_string());
        }
        definition
            .offset_at(at)
            .to_timestamp(at)
            .map_or(Reading::Unknown, Reading::Moment)
    }
}

/// The IANA name `tzid` is, or stands for: itself, a Windows name's zone, or
/// the end of a registry-prefixed id (`/mozilla.org/20050126_1/Europe/Berlin`).
fn known_name(tzid: &str) -> Option<String> {
    if TimeZone::get(tzid).is_ok() {
        return Some(tzid.to_string());
    }
    if let Some(iana) = windows::iana_name(tzid) {
        return Some(iana.to_string());
    }
    // Every `/` is another name to look up, and no real id is this long.
    let mut rest = tzid.strip_prefix('/').filter(|id| id.len() < 256)?;
    while let Some((_, tail)) = rest.split_once('/') {
        // `Area/Place` at the shortest: a bare `Berlin` is no zone, and a
        // bare `EST` at the end of an id is as likely a file name.
        if tail.contains('/') && TimeZone::get(tail).is_ok() {
            return Some(tail.to_string());
        }
        rest = tail;
    }
    None
}

/// Every offset the zone `name` has kept since 1970, or is due to.
fn offsets_kept(name: &str) -> Vec<Offset> {
    let Ok(tz) = TimeZone::get(name) else {
        return Vec::new();
    };
    let start = Timestamp::UNIX_EPOCH;
    let mut kept = vec![tz.to_offset(start)];
    for change in tz.following(start).take(MAX_CHANGES) {
        if !kept.contains(&change.offset()) {
            kept.push(change.offset());
        }
    }
    kept
}

/// A `VTIMEZONE` whose rules this build can follow.
struct Definition {
    /// `X-LIC-LOCATION`: the IANA name libical writes beside its own `TZID`.
    location: Option<String>,
    /// The offset before every change. `None` when `X-LIC-LOCATION` was all
    /// there was to read.
    before: Option<Offset>,
    /// The changes given one by one, by when they have happened.
    listed: Vec<Listed>,
    /// The `STANDARD`s and `DAYLIGHT`s with a rule, and where in the file each
    /// comes: nothing here needs to know which of the two it is.
    ruled: Vec<(usize, Observance)>,
}

/// A change of offset, ordered by the onset it is for. Of two for one moment
/// the first in the file counts.
type Change = (DateTime, Reverse<usize>, Offset);

/// The change in force from one listed onset to the next.
struct Listed {
    /// When clocks read as if the onset has happened.
    from: DateTime,
    latest: Change,
}

impl Definition {
    fn new(location: Option<String>, observances: Vec<Observance>) -> Self {
        let first = observances.iter().min_by_key(|o| o.start);
        let mut listed: Vec<Listed> = Vec::new();
        for (i, o) in observances.iter().enumerate() {
            for onset in std::iter::once(&o.start).chain(&o.listed) {
                if let Ok(from) = onset.checked_add(o.skipped()) {
                    let latest = (*onset, Reverse(i), o.to);
                    listed.push(Listed { from, latest });
                }
            }
        }
        listed.sort_by_key(|l| l.from);
        for i in 1..listed.len() {
            listed[i].latest = listed[i].latest.max(listed[i - 1].latest);
        }
        Self {
            location,
            before: first.map(|o| o.from),
            listed,
            ruled: observances
                .into_iter()
                .enumerate()
                .filter(|(_, o)| o.yearly.is_some())
                .collect(),
        }
    }

    /// The offset in force when the zone's clocks read `at`. A time the clocks
    /// skip is read at the offset before the change, and one they repeat as
    /// the first of the two (RFC 5545 §3.3.5).
    fn offset_at(&self, at: DateTime) -> Offset {
        let halvings = self.listed.len().checked_ilog2().unwrap_or(0);
        count_work(halvings as usize + RULED_YEARS * self.ruled.len());
        let begun = self.listed.partition_point(|l| l.from <= at);
        let listed = begun.checked_sub(1).map(|i| self.listed[i].latest);
        let ruled = self.ruled.iter().flat_map(|(i, o)| {
            o.ruled_onsets(at)
                .map(move |onset| (onset, Reverse(*i), o.to))
        });
        listed.into_iter().chain(ruled).max().map_or_else(
            || self.before.unwrap_or(Offset::UTC),
            |(_, _, offset)| offset,
        )
    }

    /// Whether the zone `name` and this definition of it read `at` as two
    /// different moments.
    fn reads_apart(&self, name: &str, at: DateTime) -> bool {
        self.before.is_some()
            && TimeZone::get(name).is_ok_and(|tz| {
                tz.to_timestamp(at).ok() != self.offset_at(at).to_timestamp(at).ok()
            })
    }

    /// Whether this is not the zone `name` at all: in `year` it keeps an
    /// offset that zone has not once kept since 1970.
    ///
    /// Reading one time apart is not enough. Google and Outlook write one
    /// year's rules as if they had always held, so a time before a country
    /// moved its clock changes, or after it dropped them, reads an hour apart
    /// in a file with nothing wrong in it. Such a definition is old or
    /// simplified, and its offsets are ones the zone did keep.
    fn contradicts(&self, name: &str, year: i16) -> bool {
        count_work(MAX_CHANGES);
        let kept = offsets_kept(name);
        (1..=12)
            .filter_map(|month| Date::new(year, month, 1).ok())
            .any(|day| !kept.contains(&self.offset_at(day.at(12, 0, 0, 0))))
    }

    /// The known zone whose clocks agree with this definition's all through
    /// `year` and the year after it, so that a time in the zone, repeated or
    /// not, reads as the file means it.
    fn known_zone(&self, year: i16) -> Option<&'static str> {
        let mut day = Date::new(year, 1, 1).ok()?;
        let end = Date::new(year.checked_add(2)?, 1, 1).ok()?;
        // Wall-clock times and the moments they are here: noon every day, and
        // where two noons differ, every half hour between, to pin the change.
        let mut samples: Vec<(DateTime, Timestamp)> = Vec::with_capacity(800);
        let mut last: Option<(DateTime, Offset)> = None;
        while day < end {
            let noon = day.at(12, 0, 0, 0);
            let offset = self.offset_at(noon);
            if let Some((before, _)) = last.filter(|(_, o)| *o != offset) {
                let mut at = before;
                while at < noon {
                    samples.push((at, self.offset_at(at).to_timestamp(at).ok()?));
                    at = at.checked_add(SignedDuration::from_mins(30)).ok()?;
                }
            }
            samples.push((noon, offset.to_timestamp(noon).ok()?));
            last = Some((noon, offset));
            day = day.tomorrow().ok()?;
        }
        ZONES.iter().map(|(_, iana)| *iana).find(|iana| {
            TimeZone::get(iana).is_ok_and(|tz| {
                samples
                    .iter()
                    .all(|(at, moment)| tz.to_timestamp(*at).is_ok_and(|t| t == *moment))
            })
        })
    }
}

/// One `STANDARD` or `DAYLIGHT`: an offset, and when it comes into force.
struct Observance {
    /// `DTSTART`: the first onset, on the clock being replaced.
    start: DateTime,
    from: Offset,
    to: Offset,
    /// `RDATE`: onsets listed one by one.
    listed: Vec<DateTime>,
    /// `RRULE`: onsets every year.
    yearly: Option<Yearly>,
}

impl Observance {
    /// How much clocks put forward skip from the onset: a time in between is
    /// still read on the old clock.
    fn skipped(&self) -> SignedDuration {
        SignedDuration::from_secs(i64::from((self.to.seconds() - self.from.seconds()).max(0)))
    }

    /// The last onsets the rule gives that have happened when the clocks read
    /// `at`.
    fn ruled_onsets(&self, at: DateTime) -> impl Iterator<Item = DateTime> + '_ {
        let skipped = self.skipped();
        let ruled = self.yearly.iter().flat_map(move |rule| {
            let last = rule
                .until
                .as_ref()
                .map(until_year)
                .map_or(at.year(), |until| at.year().min(until.saturating_add(1)));
            // Three years back: `UNTIL`, stated in UTC, may end the rule just
            // before the onset of the year it names.
            (last.saturating_sub(2)..=last).filter_map(|year| self.ruled_onset(rule, year))
        });
        ruled.filter(move |onset| onset.checked_add(skipped).is_ok_and(|begun| begun <= at))
    }

    /// The rule's onset in `year`, if the rule was in force then.
    fn ruled_onset(&self, rule: &Yearly, year: i16) -> Option<DateTime> {
        let onset = rule.day.in_year(year)?.to_datetime(self.start.time());
        let ended = match &rule.until {
            None => false,
            Some(ICalTime::Utc(until)) => self.from.to_timestamp(onset).ok()? > *until,
            Some(ICalTime::Floating(until) | ICalTime::Zoned { civil: until, .. }) => {
                onset > *until
            }
            Some(ICalTime::Date(until)) => onset.date() > *until,
        };
        (onset >= self.start && !ended).then_some(onset)
    }
}

/// `FREQ=YEARLY` on one day of the year, the one shape of rule a time zone's
/// changes take.
struct Yearly {
    day: YearDay,
    until: Option<ICalTime>,
}

/// The day of the year a rule names.
enum YearDay {
    /// The same date every year.
    Fixed { month: i8, day: i8 },
    /// The second Sunday (`2`), or the last (`-1`), of the month.
    Nth {
        month: i8,
        nth: i8,
        weekday: Weekday,
    },
    /// The Sunday among these days of the month.
    Among {
        month: i8,
        days: Vec<i8>,
        weekday: Weekday,
    },
}

impl YearDay {
    fn in_year(&self, year: i16) -> Option<Date> {
        match self {
            Self::Fixed { month, day } => month_day(year, *month, *day),
            Self::Nth {
                month,
                nth,
                weekday,
            } => Date::new(year, *month, 1)
                .ok()?
                .nth_weekday_of_month(*nth, *weekday)
                .ok(),
            Self::Among {
                month,
                days,
                weekday,
            } => days
                .iter()
                .filter_map(|day| month_day(year, *month, *day))
                .find(|date| date.weekday() == *weekday),
        }
    }
}

/// A `BYMONTHDAY`: `-1` is the last day of the month.
fn month_day(year: i16, month: i8, day: i8) -> Option<Date> {
    let length = Date::new(year, month, 1).ok()?.days_in_month();
    Date::new(year, month, if day < 0 { length + 1 + day } else { day }).ok()
}

/// The year an `UNTIL` falls in.
fn until_year(until: &ICalTime) -> i16 {
    match until {
        ICalTime::Utc(at) => Offset::UTC.to_datetime(*at).year(),
        ICalTime::Floating(at) | ICalTime::Zoned { civil: at, .. } => at.year(),
        ICalTime::Date(date) => date.year(),
    }
}

/// A `VTIMEZONE` being read.
#[derive(Default)]
struct OpenZone {
    id: Option<String>,
    location: Option<String>,
    observances: Vec<Observance>,
    open: Option<OpenObservance>,
    listed: usize,
    /// Something in it this build cannot follow. A definition half understood
    /// would give confident wrong times, so it is dropped whole.
    unreadable: bool,
}

impl OpenZone {
    fn property(&mut self, name: &str, params: &str, value: &str) {
        let Some(open) = self.open.as_mut() else {
            match name {
                "TZID" => self.id = Some(unescape(value)),
                "X-LIC-LOCATION" => self.location = known_name(&unescape(value)),
                "BEGIN" => self.open = Some(OpenObservance::default()),
                _ => {}
            }
            return;
        };
        if name == "END" {
            match self.open.take().and_then(OpenObservance::close) {
                Some(observance) => {
                    self.listed += 1 + observance.listed.len();
                    self.listed += 20 * observance.yearly.iter().len();
                    self.observances.push(observance);
                }
                None => self.unreadable = true,
            }
            self.unreadable |= self.listed > MAX_LISTED_ONSETS;
            if self.unreadable {
                self.observances.clear();
            }
        } else if open.property(name, params, value).is_none() {
            self.unreadable = true;
        }
    }

    fn close(self) -> Option<(String, Definition)> {
        // `X-LIC-LOCATION` alone says enough, whatever became of the rules.
        let usable = !self.unreadable && !self.observances.is_empty();
        let named = self
            .location
            .as_deref()
            .is_some_and(|l| known_name(l).is_some());
        (usable || named).then_some((self.id?, Definition::new(self.location, self.observances)))
    }
}

/// A `STANDARD` or `DAYLIGHT` being read.
#[derive(Default)]
struct OpenObservance {
    start: Option<DateTime>,
    from: Option<Offset>,
    to: Option<Offset>,
    listed: Vec<DateTime>,
    rule: Option<String>,
}

impl OpenObservance {
    /// `None` for a value this build cannot follow. A property that has no
    /// bearing on the clock (`TZNAME`, `COMMENT`) is passed over.
    fn property(&mut self, name: &str, params: &str, value: &str) -> Option<()> {
        match name {
            "DTSTART" => self.start = Some(wall_clock(value)?),
            "TZOFFSETFROM" => self.from = Some(offset_value(value)?),
            "TZOFFSETTO" => self.to = Some(offset_value(value)?),
            "RRULE" => self.rule = Some(value.to_string()),
            "RDATE" => {
                if param(params, "VALUE").is_some_and(|v| v.eq_ignore_ascii_case("PERIOD")) {
                    return None;
                }
                for one in value.split(',') {
                    self.listed.push(wall_clock(one)?);
                }
            }
            _ => {}
        }
        Some(())
    }

    fn close(self) -> Option<Observance> {
        let start = self.start?;
        let yearly = match self.rule {
            Some(rule) => Some(yearly(&rule, start)?),
            None => None,
        };
        Some(Observance {
            start,
            from: self.from?,
            to: self.to?,
            listed: self.listed,
            yearly,
        })
    }
}

/// A date-time with no zone, the only form an onset takes.
fn wall_clock(value: &str) -> Option<DateTime> {
    match parse_bare_time(value)? {
        ICalTime::Floating(at) => Some(at),
        _ => None,
    }
}

/// An observance's `RRULE`, or `None` for one that is not a single day every
/// year.
fn yearly(rule: &str, start: DateTime) -> Option<Yearly> {
    let (mut month, mut by_day, mut month_days, mut until) = (None, None, Vec::new(), None);
    let mut is_yearly = false;
    for part in rule.split(';').filter(|p| !p.is_empty()) {
        let (key, value) = part.split_once('=')?;
        match key.trim().to_ascii_uppercase().as_str() {
            "FREQ" => is_yearly = value.eq_ignore_ascii_case("YEARLY"),
            "INTERVAL" if value == "1" => {}
            "WKST" => {}
            "UNTIL" => until = Some(parse_bare_time(value)?),
            "BYMONTH" => month = Some(value.parse().ok().filter(|m| (1..=12).contains(m))?),
            "BYDAY" => by_day = Some(weekday_value(value)?),
            "BYMONTHDAY" => {
                for d in value.split(',') {
                    let d = d.parse().ok().filter(|d| matches!(d, -31..=-1 | 1..=31))?;
                    if !month_days.contains(&d) {
                        month_days.push(d);
                    }
                }
            }
            _ => return None,
        }
    }
    let day = match (by_day, month, month_days.as_slice()) {
        _ if !is_yearly => return None,
        (None, month, []) => YearDay::Fixed {
            month: month.unwrap_or(start.month()),
            day: start.day(),
        },
        (None, month, [day]) => YearDay::Fixed {
            month: month.unwrap_or(start.month()),
            day: *day,
        },
        (Some((Some(nth), weekday)), Some(month), []) => YearDay::Nth {
            month,
            nth,
            weekday,
        },
        (Some((None, weekday)), Some(month), [_, ..]) => YearDay::Among {
            month,
            days: month_days,
            weekday,
        },
        _ => return None,
    };
    // The calendar repeats every 28 years, so 30 February never comes.
    (2000..2028).find_map(|year| day.in_year(year))?;
    Some(Yearly { day, until })
}

/// One `BYDAY` value: `2SU`, `-1SU` or `SU`.
fn weekday_value(value: &str) -> Option<(Option<i8>, Weekday)> {
    let value = value.trim();
    let (nth, name) = value.split_at_checked(value.len().checked_sub(2)?)?;
    let weekday = match name.to_ascii_uppercase().as_str() {
        "MO" => Weekday::Monday,
        "TU" => Weekday::Tuesday,
        "WE" => Weekday::Wednesday,
        "TH" => Weekday::Thursday,
        "FR" => Weekday::Friday,
        "SA" => Weekday::Saturday,
        "SU" => Weekday::Sunday,
        _ => return None,
    };
    let nth = match nth {
        "" => None,
        nth => Some(
            nth.parse::<i8>()
                .ok()
                // Not by `n.abs()`: `-128` is an `i8` and `128` is not.
                .filter(|n| matches!(n, -5..=-1 | 1..=5))?,
        ),
    };
    Some((nth, weekday))
}

#[cfg(test)]
mod tests;
