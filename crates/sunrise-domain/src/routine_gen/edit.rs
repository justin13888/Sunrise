//! What an edit of a routine is and does (`docs/02-domain/routines-and-recurrence.md`
//! §Edit scope), and which past occurrences the catch-up policy lapses at
//! read time (§Catch-up for occurrences already materialized; #331).
//!
//! Pure functions of routines and keys, with no clock and no storage, so
//! every replica derives the same answer from the same data.

use super::{ExpandError, OccurrenceKey};
use crate::routine::{Routine, RoutineCatchupPolicy, RoutinePatch};
use crate::rrule::Frequency;
use crate::validation::ValidationError;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use sunrise_id::EntityRef;
use thiserror::Error;

/// How far an edit of a routine reaches (§Edit scope): one occurrence, or
/// the routine. A routine is not split: an edit of what comes from now on is
/// an edit of the routine, which leaves the past and every touched
/// occurrence as they are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "scope")]
pub enum RoutineScope {
    /// One occurrence: the edit is written onto that occurrence's task only.
    This {
        /// The occurrence.
        key: OccurrenceKey,
    },
    /// The routine itself.
    #[default]
    All,
}

/// How far an edit of a recurring block reaches
/// (`docs/02-domain/time-blocks.md` §Recurring blocks).
///
/// Each occurrence is named by its key, the intended civil start
/// `YYYY-MM-DDTHH:MM` (§Occurrence key).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "scope")]
pub enum EditScope {
    /// One occurrence: the edit is written onto that occurrence's task only.
    This {
        /// The occurrence.
        key: String,
    },
    /// The occurrence at `key` and every one after it: the series is split
    /// there, the old routine ending before it and a new one continuing it.
    ThisAndFuture {
        /// The first occurrence the edit applies to.
        key: String,
    },
    /// The whole series: the routine itself is edited.
    #[default]
    All,
}

impl EditScope {
    /// The occurrence key the scope names, if any.
    #[must_use]
    pub fn key(&self) -> Option<&str> {
        match self {
            Self::This { key } | Self::ThisAndFuture { key } => Some(key),
            Self::All => None,
        }
    }
}

impl RoutinePatch {
    /// Whether the patch changes nothing but what one occurrence's task can
    /// carry: the template, the anchor's time and the constraint list. What
    /// an edit of scope [`RoutineScope::This`] may hold.
    #[must_use]
    pub const fn is_occurrence_edit(&self) -> bool {
        self.rrule.is_none()
            && self.timezone.is_none()
            && self.ends_at.is_none()
            && self.catchup_policy.is_none()
            && self.grace_window_s.is_none()
            && self.forgiveness_enabled.is_none()
            && self.paused.is_none()
            && self.paused_until.is_none()
            && self.archived.is_none()
            && self.shift_policy.is_none()
    }

    /// Apply the patch to `routine`, touching `updated_at` to `now`, and say
    /// what it moved. Validates the times and the deadlines it writes.
    ///
    /// Only those: each is a register of its own, so two devices can together
    /// leave an end before the start, and neither a pause nor a new title is
    /// what is wrong with that routine.
    ///
    /// # Errors
    /// [`ValidationError::Field`] when a patch of the anchor, the end or the
    /// zone leaves them invalid ([`Routine::validate_times`]), or one of the
    /// anchor or an offset leaves a deadline before its occurrence
    /// ([`Routine::validate_deadlines`]).
    pub fn apply_to(
        self,
        routine: &mut Routine,
        now: Timestamp,
    ) -> Result<PatchEffect, ValidationError> {
        let mut effect = PatchEffect::default();
        let times = self.starts_at.is_some() || self.ends_at.is_some() || self.timezone.is_some();
        let deadlines = self.starts_at.is_some()
            || self.template.as_ref().is_some_and(|t| {
                t.target_offset != routine.template.target_offset
                    || t.hard_due_offset != routine.template.hard_due_offset
            });
        if let Some(t) = self.template {
            effect.template |= routine.template != t;
            routine.template = t;
        }
        if let Some(r) = self.rrule {
            effect.structural |= routine.rrule != r;
            // The keys of the two kinds of rule are not comparable, so the
            // series ends here and another begins (ADR-0082): what was
            // counted and skipped belongs to the old one.
            let after = r.freq == Frequency::AfterCompletion;
            if routine.repeats_after_completion() != after {
                effect.new_series = true;
                routine.streak_keys.clear();
                routine.skipped_keys.clear();
            }
            routine.rrule = r;
        }
        // A zone change keeps every wall-clock time (ADR-0066 §1), so no key
        // changes and nothing is regenerated: the untouched occurrences
        // already planned in the old zone are re-pinned instead.
        if let Some(tz) = self.timezone {
            if routine.timezone != tz {
                effect.rezoned_from = Some(routine.timezone.clone());
                routine.rezone(tz);
            }
        }
        if let Some(s) = self.starts_at {
            effect.structural |= routine.starts_at != s;
            routine.starts_at = s;
        }
        if let Some(e) = self.ends_at {
            effect.structural |= routine.ends_at != e;
            routine.ends_at = e;
        }
        routine.normalize_legacy_times();
        if times {
            routine.validate_times()?;
        }
        if deadlines {
            routine.validate_deadlines()?;
        }
        if let Some(list) = self.scheduling_constraints {
            effect.template |= routine.scheduling_constraints != list;
            routine.scheduling_constraints = list;
        }
        if let Some(c) = self.catchup_policy {
            routine.catchup_policy = c;
        }
        if let Some(g) = self.grace_window_s {
            routine.grace_window_s = g;
        }
        if let Some(f) = self.forgiveness_enabled {
            routine.forgiveness_enabled = f;
        }
        if let Some(p) = self.paused {
            routine.paused = p;
        }
        if let Some(pu) = self.paused_until {
            routine.paused_until = pu;
        }
        if let Some(a) = self.archived {
            routine.archived = a;
        }
        if let Some(p) = self.shift_policy {
            routine.shift_policy = p;
        }
        routine.updated_at = now;
        Ok(effect)
    }
}

/// What [`RoutinePatch::apply_to`] moved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PatchEffect {
    /// Which occurrences exist changed: the rule, the anchor or the end.
    pub structural: bool,
    /// What each occurrence is made of changed: the template or the
    /// constraint list, which propagate to untouched occurrences.
    pub template: bool,
    /// The zone the routine moved from, when it moved.
    pub rezoned_from: Option<String>,
    /// The rule went from the calendar to after completion, or back: a new
    /// series, whose first occurrence is planned no earlier than the change.
    pub new_series: bool,
}

/// Why a series cannot be split at a key.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SplitError {
    /// The key is not `YYYY-MM-DDTHH:MM`.
    #[error("not an occurrence key: {0}")]
    BadKey(String),
    /// The series' rule does not produce the key, or its anchor is of a
    /// kind this build cannot read.
    #[error("the series has no occurrence at {0}")]
    NotAnOccurrence(String),
    /// The rule could not be expanded up to the key.
    #[error(transparent)]
    Expand(#[from] ExpandError),
}

/// What a routine's catch-up policy shows of its past open occurrences at
/// read time (§Catch-up for occurrences already materialized). Derived;
/// nothing is written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CatchupView {
    /// The occurrences hidden from Today, lists and the triage queue, and
    /// listed under the routine's "Lapsed".
    pub lapsed: BTreeSet<EntityRef>,
    /// The occurrence a `merge` policy shows in place of the lapsed ones,
    /// with how many past open occurrences it stands for.
    pub merged: BTreeMap<EntityRef, usize>,
}

impl CatchupView {
    /// Fold another routine's view into this one.
    pub fn extend(&mut self, other: Self) {
        self.lapsed.extend(other.lapsed);
        self.merged.extend(other.merged);
    }
}

/// The catch-up view of one routine's past open occurrences, `past_open`
/// oldest first, under `policy`.
///
/// `skip` lapses every one; `merge` lapses all but the latest and shows the
/// latest for all of them, once there are two; `queue` shows every one. An
/// unknown policy lapses nothing: an occurrence a newer build chose to
/// generate is shown as an ordinary task, not hidden.
#[must_use]
pub fn catchup_view(policy: &RoutineCatchupPolicy, past_open: &[EntityRef]) -> CatchupView {
    let mut view = CatchupView::default();
    match policy {
        RoutineCatchupPolicy::Skip => view.lapsed.extend(past_open.iter().copied()),
        RoutineCatchupPolicy::Merge => {
            if let [older @ .., latest] = past_open {
                if !older.is_empty() {
                    view.lapsed.extend(older.iter().copied());
                    view.merged.insert(*latest, past_open.len());
                }
            }
        }
        RoutineCatchupPolicy::Queue | RoutineCatchupPolicy::Unknown(_) => {}
    }
    view
}

/// The title an occurrence standing for `n` missed ones shows: generation's
/// `merge` and the read-time view's share it.
#[must_use]
pub fn catchup_title(title: &str, n: usize) -> String {
    format!("{title} (x{n} catch-up)")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routine_gen::civil_frame_rule;
    use crate::rrule::RRule;
    use crate::time::SunriseTime;
    use jiff::tz::TimeZone;
    use sunrise_id::EntityKind;

    fn until_of(rule: &str, zone: Option<&str>) -> Option<SunriseTime> {
        let zone = zone.map(|z| TimeZone::get(z).expect("zone"));
        civil_frame_rule(&RRule::parse(rule).expect("rule"), zone.as_ref()).until
    }

    fn floating(civil: &str) -> SunriseTime {
        SunriseTime::floating(civil.parse().expect("civil"))
    }

    /// An `UNTIL` in another zone is read at its wall clock in the series'.
    #[test]
    fn a_civil_frame_until_in_another_zone_is_its_wall_clock_in_the_series_zone() {
        let mut rule = RRule::parse("FREQ=DAILY").expect("rule");
        rule.until = Some(SunriseTime::zoned(
            "2026-03-05T09:00".parse().expect("civil"),
            "America/New_York",
        ));
        let tokyo = TimeZone::get("Asia/Tokyo").expect("zone");
        assert_eq!(
            civil_frame_rule(&rule, Some(&tokyo)).until,
            Some(floating("2026-03-05T23:00"))
        );
    }

    /// An instant `UNTIL` is read at its wall clock in the series' zone.
    #[test]
    fn a_civil_frame_instant_until_is_its_wall_clock_in_the_series_zone() {
        assert_eq!(
            until_of("FREQ=DAILY;UNTIL=20260305T000000Z", Some("Asia/Tokyo")),
            Some(floating("2026-03-05T09:00"))
        );
    }

    /// A floating series has no zone: a zoned `UNTIL` bounds its own wall
    /// clock, and an instant one is left as is.
    #[test]
    fn a_floating_series_keeps_a_zoned_until_wall_clock_and_an_instant_until() {
        let mut rule = RRule::parse("FREQ=DAILY").expect("rule");
        rule.until = Some(SunriseTime::zoned(
            "2026-03-05T09:00".parse().expect("civil"),
            "Asia/Tokyo",
        ));
        assert_eq!(
            civil_frame_rule(&rule, None).until,
            Some(floating("2026-03-05T09:00"))
        );
        let at: Timestamp = "2026-03-05T00:00:00Z".parse().expect("ts");
        rule.until = Some(SunriseTime::instant(at));
        assert_eq!(
            civil_frame_rule(&rule, None).until,
            Some(SunriseTime::instant(at))
        );
    }

    fn ids(n: u8) -> Vec<EntityRef> {
        (1..=n)
            .map(|i| EntityRef::new(EntityKind::Task, [i; 16]))
            .collect()
    }

    #[test]
    fn skip_lapses_every_past_open_occurrence() {
        let v = catchup_view(&RoutineCatchupPolicy::Skip, &ids(3));
        assert_eq!(v.lapsed.len(), 3);
        assert!(v.merged.is_empty());
    }

    #[test]
    fn merge_shows_the_latest_for_all_of_them() {
        let t = ids(3);
        let v = catchup_view(&RoutineCatchupPolicy::Merge, &t);
        assert_eq!(v.lapsed, t[..2].iter().copied().collect());
        assert_eq!(v.merged.get(&t[2]), Some(&3));
        let one = catchup_view(&RoutineCatchupPolicy::Merge, &t[..1]);
        assert_eq!(one, CatchupView::default());
    }

    #[test]
    fn queue_and_an_unknown_policy_show_every_one() {
        assert_eq!(
            catchup_view(&RoutineCatchupPolicy::Queue, &ids(3)),
            CatchupView::default()
        );
        let unknown = RoutineCatchupPolicy::from_raw("later");
        assert_eq!(catchup_view(&unknown, &ids(3)), CatchupView::default());
    }
}
