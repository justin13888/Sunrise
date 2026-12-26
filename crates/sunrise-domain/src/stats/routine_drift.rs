//! Routine drift: how far a Routine's completions have fallen behind its own
//! cadence, the number the spec's tuning step keys on.

use crate::routine_gen::{ExpandError, RoutineView};
use jiff::tz::TimeZone;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sunrise_id::EntityRef;

/// Drift window for routine tuning: the last 4 weeks.
pub const DRIFT_WINDOW_WEEKS: u32 = 4;

/// Default drift threshold: suggest tuning a Routine once more than 30% of its
/// occurrences in the window went uncompleted. Not user-facing (the spec puts
/// it behind the debug menu), hence a constant rather than a setting.
pub const DEFAULT_DRIFT_THRESHOLD: f64 = 0.30;

/// How far one Routine has drifted from its own cadence.
///
/// `missed` counts every occurrence in the window that was **not** completed,
/// whether it was explicitly skipped or simply never done — that is the "> 30%
/// skipped" the spec's tuning step keys on. `skipped` reports the explicit
/// subset separately, because "you skip this deliberately every Friday" and
/// "you keep forgetting this" want different suggestions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoutineDrift {
    /// Routine id.
    pub routine: EntityRef,
    /// Its template title, for display.
    pub title: String,
    /// Occurrences the rrule produced in the window.
    pub expected: u32,
    /// Of those, completed within the streak rules.
    pub completed: u32,
    /// Of those, explicitly skipped.
    pub skipped: u32,
    /// `expected - completed`.
    pub missed: u32,
    /// `missed / expected`, or `0.0` when the window held no occurrences.
    pub drift: f64,
    /// Whether `drift` exceeds the caller's threshold — the "suggest pausing /
    /// changing cadence" trigger.
    pub over_threshold: bool,
    /// Current streak, straight off the Routine (see [`crate::streak`]).
    pub streak: i64,
    /// Last completion, if any.
    pub last_completed_at_ms: Option<u64>,
    /// Whether the routine is already paused (a paused routine needs no pause
    /// suggestion).
    pub paused: bool,
}

/// Measure one Routine's drift over `window`, for a reader in `reader` (where
/// a floating routine's occurrences fall).
///
/// Pure: the occurrence set comes from [`crate::Routine::series_in`], completion comes from the
/// Routine's own `streak_keys` (the idempotency-key set the streak mechanics
/// already maintain), and explicit skips from `skipped_keys`.
/// No database, no clock.
pub fn routine_drift(
    routine: &RoutineView,
    window: (Timestamp, Timestamp),
    threshold: f64,
    reader: &TimeZone,
) -> Result<RoutineDrift, ExpandError> {
    // `series_in` (not `Routine::occurrences_in`) on purpose: the drift
    // measure needs the *unfiltered* occurrence set, because an explicitly
    // skipped occurrence is a data point, and `occurrences_in` drops exactly
    // those.
    let occurrences = routine.series_in(window, reader)?;
    let mut completed = 0u32;
    let mut skipped = 0u32;
    for occ in &occurrences {
        if routine.streak_key_seen(&occ.key) {
            completed = completed.saturating_add(1);
        } else if routine.is_skipped(&occ.key) {
            skipped = skipped.saturating_add(1);
        }
    }
    let expected = u32::try_from(occurrences.len()).unwrap_or(u32::MAX);
    let missed = expected.saturating_sub(completed);
    let drift = if expected == 0 {
        0.0
    } else {
        f64::from(missed) / f64::from(expected)
    };
    Ok(RoutineDrift {
        routine: routine.id,
        title: routine.template.title.clone(),
        expected,
        completed,
        skipped,
        missed,
        drift,
        over_threshold: expected > 0 && drift > threshold,
        streak: routine.streak.streak_counter,
        last_completed_at_ms: routine
            .streak
            .last_completed_at
            .as_ref()
            .and_then(|t| t.resolve_in(reader))
            .and_then(|t| u64::try_from(t.as_millisecond()).ok()),
        paused: routine.paused,
    })
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{eref, ts, utc, MON, WEEK_MS};
    use super::*;
    use crate::common::Energy;
    use crate::routine::{Routine, RoutineCatchupPolicy, TaskTemplate};
    use crate::routine_gen::OccurrenceKey;
    use crate::rrule::RRule;
    use crate::unknown::Unknowns;
    use sunrise_id::EntityKind;

    fn daily_routine() -> Routine {
        Routine {
            id: eref(EntityKind::Routine, 5),
            created_at: ts(MON),
            updated_at: ts(MON),
            template: TaskTemplate {
                title: "Stretch".into(),
                stream_id: Some(eref(EntityKind::Stream, 9)),
                contexts: Vec::new(),
                energy: Some(Energy::Low),
                priority: None,
                estimated_duration_s: None,
                body: None,
                target_offset: None,
                hard_due_offset: None,
                unknown: crate::Unknowns::new(),
            },
            rrule: RRule::parse("FREQ=DAILY").unwrap(),
            timezone: "UTC".into(),
            starts_at: ts(MON).into(),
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

    /// [`super::routine_drift`] of `r` as a view reads it at the window's end.
    fn routine_drift(
        r: &Routine,
        window: (Timestamp, Timestamp),
        threshold: f64,
        reader: &TimeZone,
    ) -> Result<RoutineDrift, ExpandError> {
        let none: [(u8, crate::Shift); 0] = [];
        let view = r.clone().view(window.1, reader, &none);
        super::routine_drift(&view, window, threshold, reader)
    }

    /// The 7 occurrence keys a daily routine anchored at `MON` produces in the
    /// week that starts there.
    fn week_keys() -> Vec<OccurrenceKey> {
        (0..7)
            .map(|d| {
                let z = ts(MON + d * 86_400_000).to_zoned(utc());
                format!("{:04}-{:02}-{:02}T00:00", z.year(), z.month(), z.day()).into()
            })
            .collect()
    }

    #[test]
    fn a_routine_completed_every_day_has_zero_drift() {
        let mut r = daily_routine();
        r.streak_keys = week_keys();
        r.streak_keys.sort();
        let d = routine_drift(
            &r,
            (ts(MON), ts(MON + WEEK_MS)),
            DEFAULT_DRIFT_THRESHOLD,
            &TimeZone::UTC,
        )
        .unwrap();
        assert_eq!(d.expected, 7);
        assert_eq!(d.completed, 7);
        assert_eq!(d.missed, 0);
        assert!((d.drift - 0.0).abs() < f64::EPSILON);
        assert!(!d.over_threshold);
        assert_eq!(d.streak, 7);
    }

    #[test]
    fn missing_more_than_thirty_percent_trips_the_tuning_threshold() {
        let mut r = daily_routine();
        // 4 of 7 done → 3 missed → drift 3/7 ≈ 0.4286 > 0.30.
        let mut keys = week_keys();
        keys.truncate(4);
        keys.sort();
        r.streak_keys = keys;

        let d = routine_drift(
            &r,
            (ts(MON), ts(MON + WEEK_MS)),
            DEFAULT_DRIFT_THRESHOLD,
            &TimeZone::UTC,
        )
        .unwrap();
        assert_eq!((d.expected, d.completed, d.missed), (7, 4, 3));
        assert!((d.drift - 3.0 / 7.0).abs() < 1e-12);
        assert!(d.over_threshold);
    }

    #[test]
    fn exactly_at_the_threshold_does_not_trip_it() {
        let mut r = daily_routine();
        // 7 of 10 done over 10 days → drift exactly 0.30, which is not "> 30%".
        let keys: Vec<OccurrenceKey> = (0..10)
            .map(|d| {
                let z = ts(MON + d * 86_400_000).to_zoned(utc());
                format!("{:04}-{:02}-{:02}T00:00", z.year(), z.month(), z.day()).into()
            })
            .take(7)
            .collect();
        r.streak_keys = keys;
        r.streak_keys.sort();
        let d = routine_drift(
            &r,
            (ts(MON), ts(MON + 10 * 86_400_000)),
            DEFAULT_DRIFT_THRESHOLD,
            &TimeZone::UTC,
        )
        .unwrap();
        assert_eq!((d.expected, d.completed, d.missed), (10, 7, 3));
        assert!(!d.over_threshold, "drift was {}", d.drift);
    }

    #[test]
    fn explicit_skips_count_as_missed_but_are_reported_separately() {
        let mut r = daily_routine();
        let keys = week_keys();
        r.streak_keys = keys[..5].to_vec();
        r.streak_keys.sort();
        r.skipped_keys = keys[5..].to_vec();

        let d = routine_drift(
            &r,
            (ts(MON), ts(MON + WEEK_MS)),
            DEFAULT_DRIFT_THRESHOLD,
            &TimeZone::UTC,
        )
        .unwrap();
        assert_eq!((d.completed, d.skipped, d.missed), (5, 2, 2));
    }

    #[test]
    fn an_empty_window_yields_zero_drift_and_no_suggestion() {
        let r = daily_routine();
        // A window entirely before the routine's anchor produces nothing.
        let d = routine_drift(
            &r,
            (ts(MON - 10 * WEEK_MS), ts(MON - 9 * WEEK_MS)),
            DEFAULT_DRIFT_THRESHOLD,
            &TimeZone::UTC,
        )
        .unwrap();
        assert_eq!(d.expected, 0);
        assert!(!d.over_threshold, "no occurrences is not drift");
    }

    /// `title`, `last_completed_at_ms` and `paused` are carried straight
    /// through from the Routine, and nothing asserted any of the three: a
    /// drift row could have reported an empty title, no last completion, and
    /// the wrong paused flag with the suite green. The fixture sets all three
    /// away from their defaults so the plumbing is what is being read.
    #[test]
    fn drift_carries_the_routines_title_last_completion_and_paused_flag() {
        let mut r = daily_routine();
        r.template.title = "Water the ferns".into();
        r.streak_keys = week_keys()[..4].to_vec();
        r.paused = true;
        let none: [(u8, crate::Shift); 0] = [];
        let r = r.view(ts(MON + 3 * 86_400_000), &TimeZone::UTC, &none);

        let d = super::routine_drift(
            &r,
            (ts(MON), ts(MON + WEEK_MS)),
            DEFAULT_DRIFT_THRESHOLD,
            &TimeZone::UTC,
        )
        .unwrap();
        assert_eq!(d.routine, r.id);
        assert_eq!(
            d.title, "Water the ferns",
            "the row is what the History view labels the routine with"
        );
        assert_eq!(
            d.last_completed_at_ms,
            Some(MON + 3 * 86_400_000),
            "epoch milliseconds, of the newest counted occurrence"
        );
        assert!(
            d.paused,
            "a paused routine needs no pause suggestion, so the caller must be told"
        );
        assert_eq!(d.streak, 4);
        // And pausing does **not** suppress the occurrence set: `routine_drift`
        // calls `expand` rather than `Routine::occurrences_in` on purpose, so a
        // paused routine still reports the drift that led to the pause.
        assert_eq!(d.expected, 7, "a paused routine is still measured");
    }

    /// `ends_at` truncates the occurrence set, so a routine that finished
    /// mid-window is not scored against the days it was never meant to run.
    /// Without this, a finished routine reads as 100% drift forever.
    #[test]
    fn an_ends_at_inside_the_window_truncates_the_expected_occurrences() {
        let mut r = daily_routine();
        // Four days of a seven-day window: MON, +1, +2, +3. The bound is
        // inclusive (`o.at <= end`), so the occurrence landing exactly on
        // `ends_at` counts.
        r.ends_at = Some(ts(MON + 3 * 86_400_000).into());
        r.streak_keys = week_keys()[..4].to_vec();
        r.streak_keys.sort();

        let d = routine_drift(
            &r,
            (ts(MON), ts(MON + WEEK_MS)),
            DEFAULT_DRIFT_THRESHOLD,
            &TimeZone::UTC,
        )
        .unwrap();
        assert_eq!(
            d.expected, 4,
            "the three days after `ends_at` are not occurrences"
        );
        assert_eq!(d.completed, 4);
        assert_eq!(d.missed, 0, "a routine that ended has not drifted");
        assert!(!d.over_threshold);

        // The same routine without the bound is scored over the whole window,
        // which is what makes the truncation load-bearing rather than a no-op.
        let mut unbounded = r.clone();
        unbounded.ends_at = None;
        let d2 = routine_drift(
            &unbounded,
            (ts(MON), ts(MON + WEEK_MS)),
            DEFAULT_DRIFT_THRESHOLD,
            &TimeZone::UTC,
        )
        .unwrap();
        assert_eq!((d2.expected, d2.missed), (7, 3));
    }

    /// A routine whose zone this build does not know is not read in UTC: its
    /// legacy instant anchor has no zone to pin to, so it reads as floating
    /// (`crate::routine::read_legacy_instant`) and its occurrences fall where
    /// the reader is.
    #[test]
    fn an_unresolvable_timezone_reads_in_the_readers_zone_not_utc() {
        let mut r = daily_routine();
        r.timezone = "Mars/Olympus".into();
        let kolkata = TimeZone::get("Asia/Kolkata").unwrap();
        let d = routine_drift(
            &r,
            (ts(MON), ts(MON + WEEK_MS)),
            DEFAULT_DRIFT_THRESHOLD,
            &kolkata,
        )
        .unwrap();
        assert_eq!(d.expected, 7);
        let occ = r.series_in((ts(MON), ts(MON + WEEK_MS)), &kolkata).unwrap();
        let first = occ.first().unwrap();
        assert_eq!(
            first.at.to_zoned(kolkata).datetime().time(),
            first.civil.time(),
            "at its wall clock in the reader's zone"
        );
    }
}
