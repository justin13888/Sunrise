//! A routine as a view reads it: with its streak as of now, the occurrence
//! that comes next and the ones the user skipped, each by its key, so no
//! client works out or spells one itself; and the Routines list's rows.

use super::OccurrenceKey;
use crate::routine::{materialization_horizon_days, Routine};
use crate::rrule::RRule;
use crate::shift::Shift;
use crate::streak::DerivedStreak;
use jiff::tz::TimeZone;
use jiff::Timestamp;
use serde::Serialize;
use sunrise_id::EntityRef;

/// One occurrence and when it is due.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DueOccurrence {
    /// Its key, to hand back in a command that names it.
    pub key: OccurrenceKey,
    /// When it is due, for the reader the view was made for.
    pub at: Timestamp,
}

/// A coming occurrence that is skipped, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkippedOccurrence {
    /// Its key, to hand back to a command that un-skips it.
    pub key: OccurrenceKey,
    /// When it was due, for the reader the view was made for.
    pub at: Timestamp,
    /// Whether a context shift skips it, under the routine's `skip` policy,
    /// rather than the user. The end of the shift gives it back; an un-skip
    /// does not.
    pub by_shift: bool,
}

/// A routine and what follows from it now. Derived on every read; none of it
/// is stored or synced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoutineView {
    /// The routine as stored.
    #[serde(flatten)]
    pub routine: Routine,
    /// Its streak ([`Routine::streak_as_of`]).
    pub streak: DerivedStreak,
    /// Its next occurrence inside the materialization horizon. For a routine
    /// that repeats after completion, the open one, which may be past due.
    pub next: Option<DueOccurrence>,
    /// The coming occurrences that are skipped, soonest first. An un-skip can
    /// give back each the user skipped.
    pub skipped: Vec<SkippedOccurrence>,
}

impl std::ops::Deref for RoutineView {
    type Target = Routine;

    fn deref(&self) -> &Routine {
        &self.routine
    }
}

impl Routine {
    /// This routine as a view reads it at `now` for a reader in `reader`,
    /// under the live `shifts` (ADR-0073 §4).
    ///
    /// The lookahead is the routine's own materialization horizon, so a
    /// yearly routine still resolves while a daily one stays cheap. A routine
    /// that repeats after completion has no calendar to look along: its
    /// occurrences and its streak come from its tasks, which the engine adds.
    #[must_use]
    pub fn view<K: Ord>(
        self,
        now: Timestamp,
        reader: &TimeZone,
        shifts: &[(K, Shift)],
    ) -> RoutineView {
        let hours = i64::from(materialization_horizon_days(&self.rrule.freq)) * 24;
        let end = now
            .checked_add(jiff::SignedDuration::from_hours(hours))
            .unwrap_or(Timestamp::MAX);
        let generation = self
            .occurrences_under_shifts((now, end), reader, shifts, &self.shift_policy)
            .unwrap_or_default();
        let next = generation
            .generate
            .into_iter()
            .next()
            .map(|o| DueOccurrence {
                key: o.occurrence.key,
                at: o.occurrence.at,
            });
        let mut skipped: Vec<SkippedOccurrence> = generation
            .skipped
            .into_iter()
            .map(|o| SkippedOccurrence {
                key: o.key,
                at: o.at,
                by_shift: true,
            })
            .collect();
        if !self.skipped_keys.is_empty() && !self.archived && !self.deleted {
            let series = self.series_in((now, end), reader).unwrap_or_default();
            skipped.extend(
                series
                    .into_iter()
                    .filter(|o| self.is_skipped(&o.key))
                    .map(|o| SkippedOccurrence {
                        key: o.key,
                        at: o.at,
                        by_shift: false,
                    }),
            );
            skipped.sort_by(|a, b| (a.at, &a.key).cmp(&(b.at, &b.key)));
        }
        let policy = self.shift_policy.clone();
        RoutineView {
            streak: self.streak_as_of_across(now, reader, shifts, &policy),
            next,
            skipped,
            routine: self,
        }
    }
}

/// One projected row of the Routines list: the routine's template title, a
/// human-readable RRULE summary, and its next occurrence.
///
/// The parsed rule and the whole template are carried alongside the prose
/// because both are lossy in the other direction: `RoutinePatch.template`
/// replaces the *whole* template, so an edit that only changes a title must
/// still send back the stream, priority and contexts it did not touch, and
/// [`crate::rrule::rrule_summary`] cannot be parsed back into the rule it
/// described.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineRow {
    /// Routine id.
    pub id: EntityRef,
    /// Template title.
    pub title: String,
    /// Human-readable recurrence summary (e.g. `every 2 weeks on Mo, We`).
    pub rrule: String,
    /// Next occurrence at or after "now", if one exists inside the routine's
    /// materialization horizon.
    pub next: Option<Timestamp>,
    /// Whether the routine is paused (no occurrences are generated).
    pub paused: bool,
    /// The routine's task template, kept so an edit patches the fields the
    /// user changed and leaves the rest exactly as they were.
    pub template: crate::routine::TaskTemplate,
    /// The parsed recurrence, kept because the summary string is lossy and
    /// cannot be patched back.
    pub rule: RRule,
    /// Current streak counter, so a Routines list can answer "am I keeping
    /// this up?" without a second query per row.
    pub streak: i64,
}

/// Project routines into [`RoutineRow`]s.
#[must_use]
pub fn routine_rows(routines: &[RoutineView]) -> Vec<RoutineRow> {
    routines
        .iter()
        .map(|r| RoutineRow {
            id: r.id,
            title: r.template.title.clone(),
            rrule: crate::rrule::rrule_summary(&r.rrule),
            next: r.next.as_ref().map(|n| n.at),
            paused: r.paused,
            template: r.template.clone(),
            rule: r.rrule.clone(),
            streak: r.streak.streak_counter,
        })
        .collect()
}

#[cfg(test)]
mod row_tests {
    use super::*;
    use crate::routine::{RoutineCatchupPolicy, TaskTemplate};
    use crate::unknown::Unknowns;
    use crate::SunriseTime;
    use sunrise_id::EntityKind;

    /// 2026-01-01T00:00:00Z — the fixed "now" for routine projection tests.
    fn now() -> Timestamp {
        "2026-01-01T00:00:00Z".parse().expect("valid timestamp")
    }

    fn rows(r: Routine) -> Vec<RoutineRow> {
        let none: [(u8, Shift); 0] = [];
        routine_rows(&[r.view(now(), &TimeZone::UTC, &none)])
    }

    /// A view names the next occurrence and the skipped ones ahead by key,
    /// and the next is not one that was skipped.
    #[test]
    fn a_view_names_what_can_be_skipped_and_given_back() {
        let mut r = fake_routine(1, "Water plants", "FREQ=DAILY", "2026-01-01T09:00:00Z");
        r.skipped_keys = vec!["2025-12-30T09:00".into(), "2026-01-01T09:00".into()];
        let none: [(u8, Shift); 0] = [];
        let v = r.view(now(), &TimeZone::UTC, &none);
        assert_eq!(v.next.unwrap().key.as_str(), "2026-01-02T09:00");
        let skipped: Vec<_> = v.skipped.iter().map(|o| o.key.as_str()).collect();
        assert_eq!(skipped, ["2026-01-01T09:00"]);
    }

    fn fake_routine(idx: u8, title: &str, rrule: &str, starts_at: &str) -> Routine {
        Routine {
            id: EntityRef::new(EntityKind::Routine, [idx; 16]),
            created_at: Timestamp::UNIX_EPOCH,
            updated_at: Timestamp::UNIX_EPOCH,
            template: TaskTemplate {
                title: title.into(),
                stream_id: None,
                contexts: Vec::new(),
                energy: None,
                priority: None,
                estimated_duration_s: None,
                body: None,
                target_offset: None,
                hard_due_offset: None,
                unknown: crate::Unknowns::new(),
            },
            rrule: RRule::parse(rrule).expect("valid rrule"),
            timezone: "UTC".into(),
            starts_at: crate::SunriseTime::zoned(
                starts_at
                    .parse::<Timestamp>()
                    .expect("valid timestamp")
                    .to_zoned(TimeZone::UTC)
                    .datetime(),
                "UTC",
            ),
            ends_at: None,
            scheduling_constraints: Vec::new(),
            skipped_keys: Vec::new(),
            catchup_policy: RoutineCatchupPolicy::Skip,
            grace_window_s: None,
            forgiveness_enabled: true,
            shift_policy: crate::ShiftPolicy::Pause,
            streak_keys: Vec::new(),
            paused: false,
            paused_until: None,
            archived: false,
            deleted: false,
            unknown: Unknowns::new(),
        }
    }

    #[test]
    fn rrule_summary_reads_as_english() {
        let daily = fake_routine(1, "t", "FREQ=DAILY", "2026-01-01T09:00:00Z");
        assert_eq!(crate::rrule::rrule_summary(&daily.rrule), "every day");

        let biweekly = fake_routine(
            2,
            "t",
            "FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE",
            "2026-01-05T09:00:00Z",
        );
        assert_eq!(
            crate::rrule::rrule_summary(&biweekly.rrule),
            "every 2 weeks on Mo, We"
        );

        let monthly = fake_routine(
            3,
            "t",
            "FREQ=MONTHLY;BYMONTHDAY=1;COUNT=6",
            "2026-01-01T09:00:00Z",
        );
        assert_eq!(
            crate::rrule::rrule_summary(&monthly.rrule),
            "every month day 1 ×6"
        );
    }

    #[test]
    fn every_phrase_the_parser_accepts_summarizes_back() {
        // The two halves are inverses in prose, not in bytes: this pins that
        // the summary of a parsed phrase is at least *readable*, and that the
        // round-trippable form still survives the domain parser.
        for text in ["every day", "every 3 days", "weekdays", "monthly on day 1"] {
            let rule = crate::recur::parse_recurrence(text).expect("parses");
            let summary = crate::rrule::rrule_summary(&rule);
            assert!(summary.starts_with("every"), "{text} -> {summary}");
        }
    }

    #[test]
    fn routine_rows_resolve_the_next_occurrence() {
        let daily = fake_routine(1, "Water plants", "FREQ=DAILY", "2026-01-01T09:00:00Z");
        let rows = rows(daily);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Water plants");
        assert_eq!(rows[0].rrule, "every day");
        assert_eq!(
            rows[0].next,
            Some("2026-01-01T09:00:00Z".parse().expect("valid timestamp"))
        );
    }

    #[test]
    fn routine_rows_project_a_paused_routine_with_no_next() {
        let mut r = fake_routine(1, "Water plants", "FREQ=DAILY", "2026-01-01T09:00:00Z");
        r.paused = true;
        let rows = rows(r);
        assert!(rows[0].paused);
        assert_eq!(rows[0].next, None);
    }

    #[test]
    fn routine_rows_report_no_next_past_the_series_end() {
        // A daily series that stopped in 2025 has nothing left to schedule.
        let r = fake_routine(
            1,
            "Old habit",
            "FREQ=DAILY;UNTIL=20250601T000000Z",
            "2025-01-01T09:00:00Z",
        );
        let rows = rows(r);
        assert_eq!(rows[0].next, None);
    }

    #[test]
    fn a_row_carries_the_template_and_the_parsed_rule_back() {
        // Both are load-bearing for editing: patching a title must not drop
        // the rest of the template, and the prose summary cannot be reparsed.
        let r = fake_routine(1, "Water plants", "FREQ=DAILY", "2026-01-01T09:00:00Z");
        let rows = rows(r.clone());
        assert_eq!(rows[0].template.title, r.template.title);
        assert_eq!(rows[0].rule, r.rrule);
    }

    fn at(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    /// The next occurrence of `r` for a reader in `zone` at `now`.
    fn next_for(r: Routine, now: &str, zone: &str) -> Option<Timestamp> {
        let none: [(u8, Shift); 0] = [];
        let zone = TimeZone::get(zone).unwrap();
        r.view(at(now), &zone, &none).next.map(|n| n.at)
    }

    /// Daily, from 09:00 on 2026-03-02, anchored as `starts_at`.
    fn daily_at_nine(starts_at: SunriseTime) -> Routine {
        Routine {
            starts_at,
            ..fake_routine(1, "Stretch", "FREQ=DAILY", "2026-03-02T09:00:00Z")
        }
    }

    fn nine() -> jiff::civil::DateTime {
        jiff::civil::date(2026, 3, 2).at(9, 0, 0, 0)
    }

    /// 12:00Z on 2026-03-07 is 07:00 in Toronto and 13:00 in Berlin, so
    /// Toronto's 09:00 is still ahead and Berlin's has passed for the day.
    #[test]
    fn a_floating_routine_fires_at_its_wall_clock_in_the_readers_zone() {
        let next = |reader| {
            next_for(
                daily_at_nine(SunriseTime::floating(nine())),
                "2026-03-07T12:00Z",
                reader,
            )
        };
        assert_eq!(
            next("America/Toronto"),
            Some(at("2026-03-07T14:00Z")),
            "09:00 EST today"
        );
        assert_eq!(
            next("Europe/Berlin"),
            Some(at("2026-03-08T08:00Z")),
            "09:00 CET tomorrow"
        );
        assert_eq!(next("UTC"), Some(at("2026-03-08T09:00Z")));
    }

    /// A floating 09:00 follows the clock across a DST change, the day of
    /// spring-forward and the day of fall-back alike.
    #[test]
    fn a_floating_routine_keeps_its_wall_clock_across_dst() {
        let next = |now: &str| {
            next_for(
                daily_at_nine(SunriseTime::floating(nine())),
                now,
                "America/Toronto",
            )
        };
        assert_eq!(
            next("2026-03-08T05:00Z"),
            Some(at("2026-03-08T13:00Z")),
            "09:00 EDT"
        );
        assert_eq!(
            next("2026-11-01T04:00Z"),
            Some(at("2026-11-01T14:00Z")),
            "09:00 EST"
        );
    }

    /// A whole day is where the reader is, ahead until it ends, and keyed on
    /// its last minute.
    #[test]
    fn a_whole_day_is_next_until_it_is_over() {
        let routine = || daily_at_nine(SunriseTime::all_day(jiff::civil::date(2026, 3, 2)));
        // 23:58 on the 7th in Toronto, already the 8th in UTC.
        assert_eq!(
            next_for(routine(), "2026-03-08T04:58Z", "America/Toronto"),
            Some(at("2026-03-08T04:59Z"))
        );
        // The 8th there is an hour short.
        assert_eq!(
            next_for(routine(), "2026-03-08T05:00Z", "America/Toronto"),
            Some(at("2026-03-09T03:59Z"))
        );
        let civil = jiff::civil::date(2026, 3, 8).at(23, 59, 0, 0);
        assert_eq!(
            routine().occurrence_time(civil),
            SunriseTime::all_day(civil.date())
        );
        assert!(routine().produces(&"2026-03-08T23:59".into()));
    }

    /// A zoned routine fires in its own zone, whoever reads it.
    #[test]
    fn a_zoned_routine_fires_in_its_own_zone_for_any_reader() {
        let routine = daily_at_nine(SunriseTime::zoned(nine(), "Europe/Berlin"));
        let want = Some(at("2026-03-08T08:00Z"));
        for reader in ["America/Toronto", "Europe/Berlin", "UTC"] {
            assert_eq!(
                next_for(routine.clone(), "2026-03-07T12:00Z", reader),
                want,
                "{reader}"
            );
        }
    }

    /// Only an open-ended pause answers `None`; a dated pause answers its first
    /// occurrence after the date. A series that ended before now answers `None`
    /// where it would otherwise fire.
    #[test]
    fn a_pause_or_an_end_bounds_the_next_occurrence() {
        let live = daily_at_nine(SunriseTime::floating(nine()));
        let next = |r: Routine| next_for(r, "2026-03-07T12:00Z", "UTC");
        assert_eq!(next(live.clone()), Some(at("2026-03-08T09:00Z")));

        let paused = Routine {
            paused: true,
            ..live.clone()
        };
        assert_eq!(next(paused.clone()), None);
        let until = Routine {
            paused_until: Some(SunriseTime::floating(
                jiff::civil::date(2026, 3, 10).at(0, 0, 0, 0),
            )),
            ..paused
        };
        assert_eq!(next(until), Some(at("2026-03-10T09:00Z")));

        let ended = Routine {
            ends_at: Some(SunriseTime::all_day(jiff::civil::date(2026, 3, 6))),
            ..live.clone()
        };
        assert_eq!(next(ended), None);
        let ending_tomorrow = Routine {
            ends_at: Some(SunriseTime::all_day(jiff::civil::date(2026, 3, 8))),
            ..live
        };
        assert_eq!(
            next(ending_tomorrow),
            Some(at("2026-03-08T09:00Z")),
            "the end is inclusive"
        );
    }

    /// A now too close to the end of the timestamp range to add the horizon
    /// has no next occurrence rather than failing (#1204).
    #[test]
    fn a_now_at_the_end_of_time_has_no_next_occurrence() {
        let none: [(u8, Shift); 0] = [];
        let r = daily_at_nine(SunriseTime::floating(nine()));
        assert_eq!(r.view(Timestamp::MAX, &TimeZone::UTC, &none).next, None);
    }
}
