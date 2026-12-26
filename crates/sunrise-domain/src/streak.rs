//! Routine streak mechanics per `docs/08-features/recurrence-engine.md`
//! §Streak counter and `docs/02-domain/routines-and-recurrence.md`
//! §Streak counter.
//!
//! What is stored is the set of occurrences completed on time
//! ([`Routine::streak_keys`]); the streak is derived from it and the rule
//! whenever it is read, so two devices that complete different occurrences
//! both count, and nothing stored can disagree with the keys.
//!
//! 1. **Grace window.** A completion at or before `due + grace_window` is on
//!    time. The window is per-Routine ([`Routine::grace_window_s`]), defaults
//!    to 24h, and is clamped to 7 days.
//! 2. **Once each.** A key is added once, so `done → todo → done` on one
//!    occurrence, or two devices completing it, counts once.
//! 3. **Forgiveness.** An occurrence that is neither counted nor skipped is a
//!    miss and resets the streak. The forgiveness rule (on by default,
//!    per-Routine toggle) absorbs one miss per rolling 30-day window instead,
//!    anchored at the start of the run.
//!
//! The caller feeds `now` from the injected `Clock`; nothing here reads a wall
//! clock.

use crate::routine::Routine;
use crate::routine_gen::{Occurrence, OccurrenceKey};
use crate::time::SunriseTime;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use sunrise_id::EntityRef;

/// Default completion grace window: 24 hours.
pub const DEFAULT_GRACE_WINDOW_S: u64 = 24 * 60 * 60;

/// Upper bound on a per-Routine grace window: 7 days.
pub const MAX_GRACE_WINDOW_S: u64 = 7 * 24 * 60 * 60;

/// Length of the rolling forgiveness window: 30 days, in seconds.
pub const FORGIVENESS_WINDOW_S: i64 = 30 * 24 * 60 * 60;

/// Forgivenesses allowed per rolling window.
pub const FORGIVENESS_ALLOWANCE: u32 = 1;

/// A Routine's streak, for step 3 and the snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreakRow {
    /// Routine id.
    pub routine: EntityRef,
    /// Template title.
    pub title: String,
    /// Current streak counter.
    pub streak: i64,
    /// Last completion (ms since epoch).
    pub last_completed_at_ms: Option<u64>,
    /// Fields written by a newer `DOC_SCHEMA_V` that this build does not
    /// model, preserved verbatim and re-emitted (ADR-0045 §6): a row crosses
    /// the wire inside a saved review snapshot.
    #[serde(flatten)]
    pub unknown: crate::unknown::Unknowns,
}

impl Routine {
    /// Effective grace window in seconds (default applied, clamped to
    /// [`MAX_GRACE_WINDOW_S`]).
    #[must_use]
    pub fn grace_window_seconds(&self) -> u64 {
        self.grace_window_s
            .unwrap_or(DEFAULT_GRACE_WINDOW_S)
            .min(MAX_GRACE_WINDOW_S)
    }

    /// Has this occurrence already been counted toward the streak?
    #[must_use]
    pub fn streak_key_seen(&self, key: &OccurrenceKey) -> bool {
        self.streak_keys
            .binary_search_by(|k| k.as_str().cmp(key.as_str()))
            .is_ok()
    }

    /// Whether an occurrence due at `due` and done at `done` was done within
    /// its grace window, and so counts.
    #[must_use]
    pub fn is_on_time(&self, due: Timestamp, done: Timestamp) -> bool {
        let grace = i64::try_from(self.grace_window_seconds()).unwrap_or(i64::MAX);
        done.as_second() <= due.as_second().saturating_add(grace)
    }
}

// ---- derived from the keys (ADR-0044 §3, #331) ----

/// A routine's streak, as its keys add up to it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DerivedStreak {
    /// How many occurrences in a row were done on time.
    pub streak_counter: i64,
    /// When the newest counted occurrence was due: not the moment it was
    /// completed, which no key records.
    pub last_completed_at: Option<SunriseTime>,
    /// When the current run's first occurrence was due, moved up by whole
    /// forgiveness windows.
    pub streak_started_at: Option<Timestamp>,
    /// Misses forgiven since [`Self::streak_started_at`].
    pub forgivenesses_in_window: u32,
}

impl DerivedStreak {
    /// One counted occurrence, due at `at`.
    pub(crate) fn count(&mut self, at: Timestamp) {
        self.slide_window(at);
        self.streak_counter = self.streak_counter.saturating_add(1);
        if self.streak_started_at.is_none() {
            self.streak_started_at = Some(at);
        }
        self.last_completed_at = Some(at.into());
    }

    /// One missed occurrence, due at `at`: forgiven while the window has
    /// allowance left, the end of the run otherwise. Nothing while no run
    /// has started.
    pub(crate) fn miss(&mut self, at: Timestamp, forgiveness: bool) {
        if self.streak_counter == 0 {
            return;
        }
        self.slide_window(at);
        if forgiveness && self.forgivenesses_in_window < FORGIVENESS_ALLOWANCE {
            self.forgivenesses_in_window += 1;
            return;
        }
        self.streak_counter = 0;
        self.streak_started_at = None;
        self.forgivenesses_in_window = 0;
    }

    /// Advance the forgiveness anchor by whole windows while `now` sits more
    /// than one past it, giving the allowance back on each advance.
    fn slide_window(&mut self, now: Timestamp) {
        let Some(anchor) = self.streak_started_at else {
            return;
        };
        let elapsed = now.as_second().saturating_sub(anchor.as_second());
        if elapsed <= FORGIVENESS_WINDOW_S {
            return;
        }
        let windows = elapsed / FORGIVENESS_WINDOW_S;
        let advanced = anchor
            .as_second()
            .saturating_add(windows.saturating_mul(FORGIVENESS_WINDOW_S));
        if let Ok(ts) = Timestamp::from_second(advanced) {
            self.streak_started_at = Some(ts);
        }
        self.forgivenesses_in_window = 0;
    }
}

impl Routine {
    /// The streak the keys add up to, as of the newest key: a function of the
    /// data alone, read the same on every replica, with no clock.
    ///
    /// The occurrences of the rule up to the newest key in `streak_keys` are
    /// walked in civil order, keyed in the zone the routine resolves in
    /// (UTC for a floating one, so the walk does not depend on the reader):
    ///
    /// - a **keyed** occurrence counts: the counter moves up one, and the
    ///   run's start and the last completion move with it;
    /// - a **skipped** one (`skipped_keys`) is neutral;
    /// - any other is a **miss**: it spends the forgiveness allowance of the
    ///   rolling 30-day window, or ends the run.
    ///
    /// A key the rule does not produce (the rule changed after it was
    /// counted) still counts, at its own place in the order. A miss before
    /// any run started changes nothing.
    ///
    /// No key records when its completion happened, so the grace window does
    /// not apply here: a late completion counts, and an occurrence completed
    /// after a later one first reads as a miss and stops being one when its
    /// key arrives. The grace window applies at read time, to the
    /// occurrences after the newest key ([`Routine::streak_as_of`]).
    #[must_use]
    pub fn derived_streak(&self) -> DerivedStreak {
        self.derived_streak_excusing(&|_| false)
    }

    /// [`Routine::derived_streak`], with every occurrence `excused` holds
    /// neutral as a skipped one is: neither counted nor missed. A context
    /// shift excuses what it held back ([`crate::shift`]).
    pub(crate) fn derived_streak_excusing(
        &self,
        excused: &dyn Fn(&Occurrence) -> bool,
    ) -> DerivedStreak {
        let utc = jiff::tz::TimeZone::UTC;
        let zone = self.occurrence_zone(&utc);
        // Keys are civil times at the minute, so they order in time and name
        // an occurrence whatever seconds its anchor has.
        let keyed: BTreeMap<&OccurrenceKey, jiff::civil::DateTime> = self
            .streak_keys
            .iter()
            .filter_map(|k| Some((k, k.civil()?)))
            .collect();
        let mut run = DerivedStreak::default();
        let Some((newest, newest_civil)) = keyed.last_key_value().map(|(k, c)| (*k, *c)) else {
            return run;
        };
        let place = |civil: jiff::civil::DateTime| -> Option<Timestamp> {
            zone.to_ambiguous_zoned(civil)
                .compatible()
                .ok()
                .map(|z| z.timestamp())
        };
        // Every occurrence up to the newest key, keyed or not, by key.
        let mut walk: BTreeMap<OccurrenceKey, (Timestamp, bool)> = BTreeMap::new();
        let end = place(newest_civil)
            .and_then(|t| t.checked_add(jiff::SignedDuration::from_mins(1)).ok())
            .unwrap_or(Timestamp::MAX);
        for o in self
            .series_in((Timestamp::MIN, end), &utc)
            .unwrap_or_default()
        {
            let counted = keyed.contains_key(&o.key);
            if o.key > *newest || (!counted && (self.is_skipped(&o.key) || excused(&o))) {
                continue;
            }
            walk.insert(o.key, (o.at, counted));
        }
        for (key, civil) in &keyed {
            if let Some(entry) = walk.get_mut(*key) {
                entry.1 = true;
            } else if let Some(at) = place(*civil) {
                walk.insert((*key).clone(), (at, true));
            }
        }
        for (at, counted) in walk.into_values() {
            if counted {
                run.count(at);
            } else {
                run.miss(at, self.forgiveness_enabled);
            }
        }
        run
    }

    /// This routine's streak as of `now` for a reader in `reader`: the one its
    /// keys add up to, with every occurrence after the newest key whose grace
    /// window closed before `now`, and that is neither counted nor skipped
    /// nor paused, applied as a miss. This is what a read shows, so a run that
    /// lapsed reads as lapsed before the next completion says so.
    #[must_use]
    pub fn streak_as_of(&self, now: Timestamp, reader: &jiff::tz::TimeZone) -> DerivedStreak {
        self.streak_as_of_excusing(now, reader, &|_| false)
    }

    /// [`Routine::streak_as_of`], with no occurrence `excused` holds applied
    /// as a miss. A context shift excuses what it held back
    /// ([`crate::shift`]).
    pub(crate) fn streak_as_of_excusing(
        &self,
        now: Timestamp,
        reader: &jiff::tz::TimeZone,
        excused: &dyn Fn(&Occurrence) -> bool,
    ) -> DerivedStreak {
        let mut held = self.derived_streak_excusing(excused);
        if held.streak_counter == 0 {
            return held;
        }
        let zone = self.occurrence_zone(reader);
        let after = self
            .streak_keys
            .iter()
            .filter_map(OccurrenceKey::civil)
            .max()
            .and_then(|c| zone.to_ambiguous_zoned(c).compatible().ok())
            .map(|z| z.timestamp());
        let Some(after) = after else {
            return held;
        };
        let grace = jiff::SignedDuration::from_secs(
            i64::try_from(self.grace_window_seconds()).unwrap_or(i64::MAX),
        );
        let Ok(closed_before) = now.checked_sub(grace) else {
            return held;
        };
        if closed_before <= after {
            return held;
        }
        let Ok(start) = after.checked_add(jiff::SignedDuration::from_secs(1)) else {
            return held;
        };
        for o in self
            .occurrences_in((start, closed_before), reader)
            .unwrap_or_default()
        {
            if !self.streak_key_seen(&o.key) && !excused(&o) {
                held.miss(o.at, self.forgiveness_enabled);
            }
        }
        held
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::routine::{RoutineCatchupPolicy, TaskTemplate};
    use crate::rrule::RRule;
    use crate::unknown::Unknowns;
    use sunrise_id::{EntityKind, EntityRef};

    const T0: i64 = 1_700_000_000;
    const DAY: i64 = 24 * 60 * 60;

    fn ts(secs: i64) -> Timestamp {
        Timestamp::from_second(secs).unwrap()
    }

    pub(crate) fn routine() -> Routine {
        Routine {
            id: EntityRef::new(EntityKind::Routine, [1u8; 16]),
            created_at: ts(T0),
            updated_at: ts(T0),
            template: TaskTemplate {
                title: "Stretch".into(),
                stream_id: Some(EntityRef::new(EntityKind::Stream, [2u8; 16])),
                contexts: Vec::new(),
                energy: None,
                priority: None,
                estimated_duration_s: None,
                body: None,
                target_offset: None,
                hard_due_offset: None,
                unknown: crate::Unknowns::new(),
            },
            rrule: RRule::parse("FREQ=DAILY").unwrap(),
            timezone: "UTC".into(),
            starts_at: ts(T0).into(),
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
    fn grace_window_defaults_to_24h_and_clamps_at_7_days() {
        let mut r = routine();
        assert_eq!(r.grace_window_seconds(), DEFAULT_GRACE_WINDOW_S);
        r.grace_window_s = Some(u64::try_from(365 * DAY).unwrap());
        assert_eq!(r.grace_window_seconds(), MAX_GRACE_WINDOW_S);
        r.grace_window_s = Some(0);
        assert_eq!(r.grace_window_seconds(), 0);
    }

    #[test]
    fn a_completion_is_on_time_until_its_grace_window_closes() {
        let r = routine();
        let grace = i64::try_from(DEFAULT_GRACE_WINDOW_S).unwrap();
        assert!(r.is_on_time(ts(T0), ts(T0 - DAY)), "early");
        assert!(r.is_on_time(ts(T0), ts(T0 + grace)));
        assert!(!r.is_on_time(ts(T0), ts(T0 + grace + 1)));
    }

    // ---- derived from the keys ----

    /// A daily 09:00 UTC routine from 2026-08-01, with `days` of August
    /// counted.
    fn daily(days: &[i8]) -> Routine {
        let mut r = routine();
        r.starts_at = SunriseTime::zoned(jiff::civil::date(2026, 8, 1).at(9, 0, 0, 0), "UTC");
        r.streak_keys = days
            .iter()
            .map(|d| format!("2026-08-{d:02}T09:00").into())
            .collect();
        r.streak_keys.sort();
        r
    }

    fn at(day: i8, hour: i8) -> Timestamp {
        jiff::civil::date(2026, 8, day)
            .at(hour, 0, 0, 0)
            .to_zoned(jiff::tz::TimeZone::UTC)
            .unwrap()
            .timestamp()
    }

    #[test]
    fn consecutive_keys_count_one_each() {
        let s = daily(&[1, 2, 3, 4, 5]).derived_streak();
        assert_eq!(s.streak_counter, 5);
        assert_eq!(s.streak_started_at, Some(at(1, 9)));
        assert_eq!(s.last_completed_at, Some(at(5, 9).into()));
        assert_eq!(s.forgivenesses_in_window, 0);
        assert_eq!(
            daily(&[]).derived_streak(),
            DerivedStreak {
                streak_counter: 0,
                last_completed_at: None,
                streak_started_at: None,
                forgivenesses_in_window: 0,
            }
        );
    }

    #[test]
    fn a_gap_between_keys_is_a_miss_that_forgiveness_absorbs_once() {
        let s = daily(&[1, 2, 4]).derived_streak();
        assert_eq!((s.streak_counter, s.forgivenesses_in_window), (3, 1));
        // A second miss in the window ends the run; it starts again after.
        let s = daily(&[1, 2, 4, 6, 7]).derived_streak();
        assert_eq!((s.streak_counter, s.forgivenesses_in_window), (2, 0));
        assert_eq!(s.streak_started_at, Some(at(6, 9)));
        let mut strict = daily(&[1, 2, 4]);
        strict.forgiveness_enabled = false;
        let s = strict.derived_streak();
        assert_eq!(s.streak_counter, 1);
        assert_eq!(s.streak_started_at, Some(at(4, 9)));
    }

    #[test]
    fn keys_name_occurrences_whatever_seconds_the_anchor_has() {
        let mut r = daily(&[1, 2, 3]);
        r.starts_at = SunriseTime::zoned(jiff::civil::date(2026, 8, 1).at(9, 0, 20, 0), "UTC");
        let s = r.derived_streak();
        assert_eq!((s.streak_counter, s.forgivenesses_in_window), (3, 0));
    }

    #[test]
    fn a_miss_before_any_run_spends_nothing() {
        // The 1st was never completed; the run starts on the 2nd.
        let s = daily(&[2, 3]).derived_streak();
        assert_eq!((s.streak_counter, s.forgivenesses_in_window), (2, 0));
        assert_eq!(s.streak_started_at, Some(at(2, 9)));
    }

    #[test]
    fn a_skipped_occurrence_is_neither_a_count_nor_a_miss() {
        let mut r = daily(&[1, 2, 4]);
        r.skipped_keys = vec!["2026-08-03T09:00".into()];
        let s = r.derived_streak();
        assert_eq!((s.streak_counter, s.forgivenesses_in_window), (3, 0));
    }

    #[test]
    fn a_key_the_rule_does_not_produce_still_counts() {
        let mut r = daily(&[1, 2]);
        r.streak_keys.push("2026-08-02T15:30".into());
        r.streak_keys.sort();
        assert_eq!(r.derived_streak().streak_counter, 3);
    }

    #[test]
    fn as_of_now_a_lapsed_run_reads_as_lapsed() {
        let utc = jiff::tz::TimeZone::UTC;
        let r = daily(&[1, 2, 3]);
        let held = r.derived_streak();
        assert_eq!(held.streak_counter, 3);
        // The 4th's grace window has not closed.
        assert_eq!(r.streak_as_of(at(4, 12), &utc), held);
        assert_eq!(r.streak_as_of(at(5, 9), &utc), held);
        // Closed: forgiven.
        let s = r.streak_as_of(at(5, 10), &utc);
        assert_eq!((s.streak_counter, s.forgivenesses_in_window), (3, 1));
        // Two more closed: the run is over.
        let s = r.streak_as_of(at(7, 10), &utc);
        assert_eq!((s.streak_counter, s.streak_started_at), (0, None));
        // A skipped or paused occurrence is no miss.
        let mut skip = r.clone();
        skip.skipped_keys = vec!["2026-08-04T09:00".into()];
        assert_eq!(skip.streak_as_of(at(5, 10), &utc), held);
        let mut paused = r.clone();
        paused.paused = true;
        assert_eq!(paused.streak_as_of(at(9, 10), &utc), held);
    }
}
