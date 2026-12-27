//! A recurring `VEVENT` as one Block series: its `RRULE` as the Block's
//! rule, each `EXDATE` a cancelled exception and each `RECURRENCE-ID`
//! override an exception holding what it changes. See the parent module for
//! the mapping rules.

use super::{bounded, location_of, note_from, refused_order, resolve_end, same_time, to_sunrise};
use crate::ical::{
    bare_time_value, count_work, parse_bare_time, quoted, EventNotices, ICalEvent, ICalTime,
    NoticeCode,
};
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use std::collections::BTreeMap;
use sunrise_core::ImportedFields;
use sunrise_domain::routine_gen::{occurrence_dates, parse_occurrence_key, OccurrenceDates};
use sunrise_domain::rrule::RRule;
use sunrise_domain::{BlockDraft, BlockException, BlockSeries, SunriseTime, MAX_BLOCK_TITLE_LEN};

/// The longest `RRULE` read, in bytes. One that lists every day, weekday and
/// month is under 300.
const MAX_RRULE_LEN: usize = 500;

/// The most steps one file has for finding the occurrences its `EXDATE`s and
/// overrides name, all its events together, as
/// [`sunrise_domain::routine_gen::occurrence_dates`] counts them: about a second.
///
/// Each name takes a hundred or so, however far from the start it is. Only a
/// `COUNT` on a rule whose periods differ, a monthly one say, is followed from
/// the start, at some 60 a month: ten thousand of those, ten years long, take
/// a sixth of this.
pub(crate) const MAX_RULE_STEPS: usize = 500_000_000;

/// The series `ev` states, when a Block can hold it; otherwise `None`, with
/// why reported for a rule a Block cannot hold and for an orphan override.
pub(super) fn recurrence_of(
    ev: &ICalEvent,
    draft: &BlockDraft,
    notices: &mut EventNotices,
) -> Option<BlockSeries> {
    match (&ev.rrule, &ev.recurrence_id) {
        (Some(raw), None) => series_of(raw, draft)
            .map_err(|why| {
                notices.push(
                    NoticeCode::UnmappedProperty,
                    &format!(
                        "RRULE:{} was dropped: {why}; only the first occurrence was imported",
                        quoted(raw)
                    ),
                );
            })
            .ok(),
        (_, Some(rid)) => {
            notices.push(
                NoticeCode::UnmappedProperty,
                &format!(
                    "RECURRENCE-ID:{} has no recurring event of its UID in this file; imported \
                     as a single event{}",
                    bare_time_value(rid),
                    if ev.cancelled {
                        ", though its STATUS:CANCELLED says it does not take place"
                    } else {
                        ""
                    }
                ),
            );
            None
        }
        (None, None) => None,
    }
}

/// The exceptions of `series`: a cancelled one per `EXDATE` of `ev`, and
/// one per override in `overrides` that changes its occurrence. What names
/// no occurrence is reported and dropped.
pub(super) fn exceptions_of(
    ev: &ICalEvent,
    overrides: &[&ICalEvent],
    series: &BlockSeries,
    draft: &BlockDraft,
    fields: &ImportedFields,
    steps: &mut usize,
    notices: &mut EventNotices,
) -> BTreeMap<String, BlockException> {
    let mut exceptions = BTreeMap::new();
    let ids = overrides.iter().filter_map(|o| o.recurrence_id.as_ref());
    // Never `None`: the anchor is wall clock ([`wall_clock_anchor`]).
    let Some(occurrences) = Occurrences::named(ev.exdates.iter().chain(ids), series, steps) else {
        return exceptions;
    };
    for t in &ev.exdates {
        match occurrences.get(t, series) {
            Ok((key, _)) => {
                exceptions.insert(key, BlockException::cancelled());
            }
            Err(why) => notices.push(
                NoticeCode::UnmappedProperty,
                &format!("EXDATE:{} was dropped: it {why}", bare_time_value(t)),
            ),
        }
    }
    for o in overrides {
        match exception_of(o, series, &occurrences, draft, fields, notices) {
            Ok(Some((key, x))) => {
                exceptions.insert(key, x);
            }
            Ok(None) => {}
            Err(why) => notices.push(
                NoticeCode::Skipped,
                &format!("the override of {} was dropped: {why}", overridden(o)),
            ),
        }
    }
    exceptions
}

/// Report the `EXDATE`s and overrides of an event that does not recur in
/// Sunrise, which have no series to land in.
pub(super) fn drop_recurrence(
    ev: &ICalEvent,
    overrides: &[&ICalEvent],
    notices: &mut EventNotices,
) {
    if !ev.exdates.is_empty() {
        notices.push(
            NoticeCode::UnmappedProperty,
            "EXDATE was dropped: the event does not recur in Sunrise",
        );
    }
    for o in overrides {
        notices.push(
            NoticeCode::Skipped,
            &format!(
                "the override of {} was dropped: the event does not recur in Sunrise",
                overridden(o)
            ),
        );
    }
}

/// The occurrence an override names, as a notice repeats it.
fn overridden(o: &ICalEvent) -> String {
    o.recurrence_id
        .as_ref()
        .map_or_else(String::new, bare_time_value)
}

/// The series an event with rule `raw` states, its anchor the draft's
/// bounds read as wall clock.
fn series_of(raw: &str, draft: &BlockDraft) -> Result<BlockSeries, String> {
    let mut rrule = parse_rrule(raw)?;
    let (starts_at, ends_at) = wall_clock_anchor(&draft.starts_at, &draft.ends_at)?;
    rrule.until = rrule.until.map(|u| civil_until(u, &starts_at));
    let series = BlockSeries {
        starts_at,
        ends_at,
        rrule,
        exceptions: BTreeMap::new(),
    };
    series.validate().map_err(|e| e.to_string())?;
    Ok(series)
}

/// An `RRULE` value as a rule this build expands.
///
/// `UNTIL` is read with the iCalendar time grammar (`20270101T000000Z`),
/// which the domain parser does not speak, and every other part by
/// [`RRule::parse`]. A value outside the engine subset
/// ([`RRule::first_unknown`]) is refused rather than kept: a rule this build
/// cannot expand would draw no occurrence at all. So is one longer than
/// [`MAX_RRULE_LEN`].
fn parse_rrule(raw: &str) -> Result<RRule, String> {
    if raw.len() > MAX_RRULE_LEN {
        return Err("it is longer than any rule Sunrise expands".into());
    }
    let mut until = None;
    let mut rest = Vec::new();
    for part in raw.trim().split(';').filter(|p| !p.is_empty()) {
        match part.split_once('=') {
            Some((k, v)) if k.eq_ignore_ascii_case("UNTIL") => {
                let t = parse_bare_time(v).ok_or_else(|| format!("UNTIL={v} did not parse"))?;
                until = Some(to_sunrise(&t));
            }
            _ => rest.push(part),
        }
    }
    let mut rule = RRule::parse(&rest.join(";")).map_err(|e| e.to_string())?;
    if let Some((part, value)) = rule.first_unknown() {
        return Err(format!(
            "{part}={value} is outside the rules Sunrise expands"
        ));
    }
    rule.until = until;
    drop_repeats(&mut rule.by_day);
    drop_repeats(&mut rule.by_month_day);
    drop_repeats(&mut rule.by_month);
    drop_repeats(&mut rule.by_set_pos);
    Ok(rule)
}

/// `values` without the ones said before: saying a `BY*` value twice adds no
/// occurrence, and each is tried on every day a rule is followed over.
fn drop_repeats<T: PartialEq>(values: &mut Vec<T>) {
    let mut kept: Vec<T> = Vec::with_capacity(values.len());
    for value in values.drain(..) {
        if !kept.contains(&value) {
            kept.push(value);
        }
    }
    *values = kept;
}

/// An iCalendar `UNTIL` in the anchor's civil frame, the kind an
/// `RRule.until` holds (`docs/10-cross-cutting/time.md` §Which kind each
/// field uses): floating wall clock, or a whole date as it is.
///
/// A UTC or zoned value beside a zoned anchor is the wall clock it falls on
/// in the anchor's zone. Beside a floating anchor, which has no zone, a
/// zoned value bounds its own wall clock and a UTC one its UTC wall clock,
/// as the engine reads them (`routine_gen::civil_frame_rule`).
fn civil_until(until: SunriseTime, anchor: &SunriseTime) -> SunriseTime {
    let zone = match anchor {
        SunriseTime::Zoned { tz, .. } => TimeZone::get(tz).ok(),
        _ => None,
    };
    match (&until, zone) {
        (SunriseTime::Zoned { .. } | SunriseTime::Instant { .. }, Some(zone)) => until
            .resolve_in(&TimeZone::UTC)
            .map_or(until, |at| SunriseTime::floating(zone.to_datetime(at))),
        (SunriseTime::Zoned { civil, .. }, None) => SunriseTime::floating(*civil),
        (SunriseTime::Instant { at }, None) => {
            SunriseTime::floating(TimeZone::UTC.to_datetime(*at))
        }
        _ => until,
    }
}

/// The rule's text as an `RRULE` value, its `UNTIL` in the iCalendar time
/// grammar. Beside a zoned `anchor` a time is the UTC instant it names in
/// the anchor's zone (RFC 5545 §3.3.10 wants UTC beside a zoned start);
/// beside a floating one a floating `UNTIL` stays floating; a whole date
/// stays a date.
pub(super) fn rrule_value(rule: &RRule, anchor: &SunriseTime) -> String {
    let mut text = RRule {
        until: None,
        ..rule.clone()
    }
    .to_rfc5545();
    let zone = match anchor {
        SunriseTime::Zoned { tz, .. } => TimeZone::get(tz).ok(),
        _ => None,
    };
    let until = match (&rule.until, zone) {
        (Some(SunriseTime::AllDay { date }), _) => Some(ICalTime::Date(*date)),
        (Some(SunriseTime::Floating { civil }), Some(zone)) => zone
            .to_ambiguous_timestamp(*civil)
            .compatible()
            .ok()
            .map(ICalTime::Utc),
        (Some(SunriseTime::Floating { civil }), None) => Some(ICalTime::Floating(*civil)),
        (Some(t), _) => t.resolve_in(&TimeZone::UTC).map(ICalTime::Utc),
        (None, _) => None,
    };
    if let Some(u) = until {
        text.push_str(";UNTIL=");
        text.push_str(&bare_time_value(&u));
    }
    text
}

/// A recurring event's bounds as a series anchor: wall clock, both of one
/// kind and zone.
///
/// A zoned start keeps its zone, and an end in another zone or in UTC is
/// read as wall clock in it. A UTC start is wall clock in `UTC`. A floating
/// start needs a floating end. A whole-day start has no wall-clock time to
/// repeat.
fn wall_clock_anchor(
    starts_at: &SunriseTime,
    ends_at: &SunriseTime,
) -> Result<(SunriseTime, SunriseTime), String> {
    let in_zone = |t: &SunriseTime, tz: &str| -> Option<SunriseTime> {
        let zone = TimeZone::get(tz).ok()?;
        match t {
            SunriseTime::Zoned { tz: other, .. } if other == tz => Some(t.clone()),
            SunriseTime::Zoned { .. } | SunriseTime::Instant { .. } => {
                let at = t.resolve_in(&TimeZone::UTC)?;
                Some(SunriseTime::zoned(at.to_zoned(zone).datetime(), tz))
            }
            _ => None,
        }
    };
    let mixed = || "its end is not of its start's kind".to_owned();
    match starts_at {
        SunriseTime::Zoned { tz, .. } => {
            Ok((starts_at.clone(), in_zone(ends_at, tz).ok_or_else(mixed)?))
        }
        SunriseTime::Instant { .. } => Ok((
            in_zone(starts_at, "UTC").ok_or_else(mixed)?,
            in_zone(ends_at, "UTC").ok_or_else(mixed)?,
        )),
        SunriseTime::Floating { .. } if matches!(ends_at, SunriseTime::Floating { .. }) => {
            Ok((starts_at.clone(), ends_at.clone()))
        }
        SunriseTime::Floating { .. } => Err(mixed()),
        _ => Err(
            "a recurring whole-day event is not modelled; a recurring Block repeats a \
                  wall-clock time"
                .into(),
        ),
    }
}

/// The occurrences of a series that an event's `EXDATE`s and overrides name.
struct Occurrences {
    /// The series' first start: every other one is at its time of day.
    anchor: DateTime,
    found: OccurrenceDates,
}

impl Occurrences {
    /// Those of `times` that the rule of `series` produces, as far as `steps`
    /// allow. The rule's `UNTIL` is wall clock already ([`civil_until`]).
    fn named<'a>(
        times: impl Iterator<Item = &'a ICalTime>,
        series: &BlockSeries,
        steps: &mut usize,
    ) -> Option<Self> {
        let anchor = civil_of(&series.starts_at)?;
        let dates = times
            .filter_map(|t| wall_clock_of(t, series))
            .filter(|civil| same_minute(*civil, anchor))
            .map(DateTime::date)
            .collect();
        let had = *steps;
        let found = occurrence_dates(&series.rrule, anchor, &dates, steps);
        count_work(had - *steps);
        Some(Self { anchor, found })
    }

    /// The key and wall-clock start of the occurrence `t` names, or why it
    /// names none.
    fn get(&self, t: &ICalTime, series: &BlockSeries) -> Result<(String, DateTime), &'static str> {
        let none = "names no occurrence of the rule";
        let civil = wall_clock_of(t, series)
            .filter(|civil| same_minute(*civil, self.anchor))
            .ok_or(none)?;
        let date = civil.date();
        if self.found.dates.contains(&date) {
            let start = date.to_datetime(self.anchor.time());
            return Ok((start.strftime("%Y-%m-%dT%H:%M").to_string(), start));
        }
        if self.found.stopped_at.is_some_and(|from| date >= from) {
            return Err("was not looked up: the rules in this file take too long to follow");
        }
        Err(none)
    }
}

/// Whether an occurrence at `a` has the key of one at `b` on the same day: a
/// key is a whole minute.
fn same_minute(a: DateTime, b: DateTime) -> bool {
    (a.hour(), a.minute()) == (b.hour(), b.minute())
}

/// The wall-clock value of a series' bound.
const fn civil_of(t: &SunriseTime) -> Option<DateTime> {
    match t {
        SunriseTime::Zoned { civil, .. } | SunriseTime::Floating { civil } => Some(*civil),
        _ => None,
    }
}

/// The start and end the rule gives the occurrence of `series` at wall-clock
/// `civil`.
fn rule_bounds(series: &BlockSeries, civil: DateTime) -> Option<(SunriseTime, SunriseTime)> {
    let length = civil_of(&series.starts_at)?
        .until(civil_of(&series.ends_at)?)
        .ok()?;
    let of_kind = |civil| match &series.starts_at {
        SunriseTime::Zoned { tz, .. } => SunriseTime::zoned(civil, tz.clone()),
        _ => SunriseTime::floating(civil),
    };
    Some((of_kind(civil), of_kind(civil.checked_add(length).ok()?)))
}

/// When an occurrence of `series` that starts at `t` (an `EXDATE` or a
/// `RECURRENCE-ID`) does, whether or not the rule produces one there.
///
/// `t` is read as wall clock in the anchor's frame: in its zone for a zoned
/// anchor, as written for a floating one. A whole date takes the anchor's
/// time of day. A UTC or zoned value beside a floating anchor names a
/// different occurrence for each reader, so it names none.
fn wall_clock_of(t: &ICalTime, series: &BlockSeries) -> Option<DateTime> {
    let anchor_time = civil_of(&series.starts_at)?.time();
    match (&series.starts_at, t) {
        (_, ICalTime::Date(d)) => Some(d.to_datetime(anchor_time)),
        (_, ICalTime::Floating(c)) => Some(*c),
        (SunriseTime::Zoned { tz, .. }, ICalTime::Zoned { civil, tz: other }) if other == tz => {
            Some(*civil)
        }
        (SunriseTime::Zoned { tz, .. }, _) => {
            let at = to_sunrise(t).resolve_in(&TimeZone::UTC)?;
            Some(at.to_zoned(TimeZone::get(tz).ok()?).datetime())
        }
        _ => None,
    }
}

/// The exception a `RECURRENCE-ID` override `o` writes at its occurrence:
/// a cancelled one for a `STATUS:CANCELLED` override, otherwise the bounds
/// it moves and the title, location and notes it changes from the series'.
/// `None` when it changes nothing.
fn exception_of(
    o: &ICalEvent,
    series: &BlockSeries,
    occurrences: &Occurrences,
    draft: &BlockDraft,
    fields: &ImportedFields,
    notices: &mut EventNotices,
) -> Result<Option<(String, BlockException)>, String> {
    let rid = o.recurrence_id.as_ref().ok_or("it has no RECURRENCE-ID")?;
    let (key, civil) = occurrences
        .get(rid, series)
        .map_err(|why| format!("its RECURRENCE-ID {why}"))?;
    if o.cancelled {
        return Ok(Some((key, BlockException::cancelled())));
    }
    let (rule_start, rule_end) =
        rule_bounds(series, civil).ok_or_else(|| format!("occurrence {key} has no bounds"))?;
    let mut x = BlockException::default();
    if let Some(start) = &o.dtstart {
        let end = resolve_end(start, o, notices)?;
        let (s, e) = (to_sunrise(start), to_sunrise(&end));
        if refused_order(&s, &e) {
            return Err(format!("its DTEND is not after its DTSTART ({s} .. {e})"));
        }
        x.starts_at = (!same_time(&s, &rule_start)).then_some(s);
        x.ends_at = (!same_time(&e, &rule_end)).then_some(e);
    }
    let title = o
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(t) = title.filter(|t| Some(*t) != draft.title.as_deref()) {
        x.title = Some(bounded("SUMMARY", t, MAX_BLOCK_TITLE_LEN, notices));
    }
    let location = location_of(o, notices);
    if location.is_some() && location != fields.location {
        x.location = location;
    }
    let notes = o.description.as_deref().and_then(note_from);
    if notes.is_some() && notes != fields.notes {
        x.notes = notes;
    }
    Ok((x != BlockException::default()).then_some((key, x)))
}

/// The start of occurrence `key` of `series`, of the anchor's kind, as an
/// `EXDATE` or `RECURRENCE-ID` names it.
pub(super) fn key_time(key: &str, series: &BlockSeries) -> Option<ICalTime> {
    let civil = parse_occurrence_key(key)?;
    match &series.starts_at {
        SunriseTime::Zoned { tz, .. } => Some(ICalTime::Zoned {
            civil,
            tz: tz.clone(),
        }),
        SunriseTime::Floating { .. } => Some(ICalTime::Floating(civil)),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
