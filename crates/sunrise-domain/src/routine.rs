//! Routine entity per `docs/02-domain/routines-and-recurrence.md`.

use crate::common::{Energy, NoteBody};
use crate::constraint::{validate_list as validate_constraint_list, ScheduleConstraint};
use crate::offset::CivilOffset;
use crate::routine_gen::OccurrenceKey;
use crate::rrule::{Frequency, RRule};
use crate::shift::ShiftPolicy;
use crate::task::TaskDraft;
use crate::time::SunriseTime;
use crate::unknown::{UnknownVariant, Unknowns};
use crate::validation::{validate_title, ValidationError, MAX_TASK_TITLE_LEN};
use jiff::civil;
use jiff::tz::TimeZone;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sunrise_id::EntityRef;

/// What to do when an occurrence is missed.
///
/// An unrecognised policy reads as [`RoutineCatchupPolicy::Skip`] and is
/// written back verbatim. The least surprising reading: an unknown policy must
/// not materialize a backlog of missed occurrences the user never asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutineCatchupPolicy {
    /// Skip missed occurrences silently.
    Skip,
    /// Merge missed occurrences into a single "catch up" task.
    Merge,
    /// Queue every missed occurrence as a separate task.
    Queue,
    /// A policy this build does not know, kept verbatim (ADR-0045 §6).
    Unknown(UnknownVariant),
}

crate::unknown::lossy_enum!(RoutineCatchupPolicy, fallback = Skip, {
    Skip => "skip",
    Merge => "merge",
    Queue => "queue",
});

/// Review cadence for routines (mirrors Stream cadences).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutineReviewCadence {
    /// Review weekly.
    Weekly,
    /// Review monthly.
    Monthly,
    /// No reviews.
    None,
}

/// Task template embedded in a Routine. Used to materialize occurrences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskTemplate {
    /// Title (required).
    pub title: String,
    /// The Stream each occurrence is created in, or `None` for occurrences
    /// that belong to no stream (ADR-0046 §1). The routine itself lives in
    /// the vault-meta domain whatever this says, so re-pointing it is an
    /// ordinary write. On the wire `None` is the legacy Inbox reference
    /// ([`crate::inbox::wire`]).
    #[serde(default, with = "crate::inbox::wire")]
    pub stream_id: Option<EntityRef>,
    /// Optional contexts.
    #[serde(default)]
    pub contexts: Vec<EntityRef>,
    /// Optional energy facet.
    #[serde(default)]
    pub energy: Option<Energy>,
    /// Optional priority 1..=5.
    #[serde(default)]
    pub priority: Option<u8>,
    /// Optional duration in seconds.
    #[serde(default)]
    pub estimated_duration_s: Option<u64>,
    /// Optional body.
    #[serde(default)]
    pub body: Option<NoteBody>,
    /// When each occurrence is meant to be done by, counted from its planned
    /// day ([`crate::CivilOffset`]). Absent on the wire when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_offset: Option<CivilOffset>,
    /// When each occurrence is due and no later, counted likewise. An
    /// occurrence with a hard deadline is never hidden by the catch-up
    /// policy: it stays, late, until it is done or dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hard_due_offset: Option<CivilOffset>,
    /// Fields this build does not know, re-emitted verbatim. See
    /// [`crate::unknown`]. They stay on the template; an occurrence is a new
    /// Task this build writes, and it cannot say which of them apply to one.
    #[serde(flatten)]
    pub unknown: Unknowns,
}

impl TaskTemplate {
    /// Build a `TaskDraft` for this occurrence.
    ///
    /// `planned_at` is the occurrence's planned time, of the anchor's kind
    /// ([`Routine::occurrence_time`]): a floating routine's occurrence is
    /// floating at its civil key, a zoned one's zoned in the anchor's zone.
    /// An occurrence is never an instant
    /// (`docs/11-adr/0066-times-survive-travel.md` §1). Its deadlines are the
    /// routine's to give ([`Routine::deadlines_of`]).
    #[must_use]
    pub fn to_draft(&self, planned_at: Option<SunriseTime>) -> TaskDraft {
        TaskDraft {
            title: self.title.clone(),
            body: self.body.clone(),
            stream_id: self.stream_id,
            contexts: self.contexts.clone(),
            priority: self.priority,
            energy: self.energy.clone(),
            estimated_duration_s: self.estimated_duration_s,
            planned_at,
            target_at: None,
            hard_due_at: None,
            scheduling_constraints: Vec::new(),
            assignee: None,
            // Routine occurrences inherit the Stream default, like any other
            // task; a per-occurrence lead time would have to be re-set on
            // every generated instance.
            reminder_lead_s: None,
        }
    }
}

/// serde `default` for [`Routine::forgiveness_enabled`] (the rule is on by
/// default, per `docs/02-domain/routines-and-recurrence.md`).
const fn default_true() -> bool {
    true
}

/// serde `skip_serializing_if` companion to [`default_true`].
///
/// serde hands `skip_serializing_if` a reference, so the by-reference signature
/// is forced here rather than chosen.
#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_true(b: &bool) -> bool {
    *b
}

/// serde `deserialize_with` for [`Routine::shift_policy`]: a null is the
/// field's absence, `pause`.
fn null_as_pause<'de, D: serde::Deserializer<'de>>(d: D) -> Result<ShiftPolicy, D::Error> {
    Ok(Option::<ShiftPolicy>::deserialize(d)?.unwrap_or_default())
}

/// Persisted Routine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Routine {
    /// Routine id.
    pub id: EntityRef,
    /// Creation time.
    pub created_at: Timestamp,
    /// Last update.
    pub updated_at: Timestamp,
    /// Task template materialized per occurrence.
    pub template: TaskTemplate,
    /// Recurrence rule.
    pub rrule: RRule,
    /// IANA timezone string (e.g., `"America/Los_Angeles"`): the zone the
    /// routine was set up in, and the zone a zoned anchor is pinned to.
    ///
    /// A zoned anchor names its own zone, which is kept equal to this one
    /// ([`Routine::rezone`]). A floating anchor has no zone; for it this is
    /// only where the routine was created, and the zone an instant written
    /// before `DOC_SCHEMA_V` 15 is read in ([`Routine::normalize_legacy_times`]).
    pub timezone: String,
    /// The anchor: the first occurrence's wall-clock time.
    ///
    /// `floating` (the default: "daily at 08:00" wherever the user is) or
    /// `zoned` (the user pinned a zone, or an import carried a `TZID`),
    /// `docs/11-adr/0066-times-survive-travel.md` §1. A bare instant from a
    /// build before `DOC_SCHEMA_V` 15 means `zoned` in [`Self::timezone`].
    #[serde(with = "crate::time::compat")]
    pub starts_at: SunriseTime,
    /// Optional inclusive end: `floating` or `all_day`, compared with
    /// occurrence keys in civil space (`docs/10-cross-cutting/time.md` §6).
    #[serde(default, with = "crate::time::compat::option")]
    pub ends_at: Option<SunriseTime>,
    /// Scheduling constraints (value list; whole list is one LWW register).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scheduling_constraints: Vec<ScheduleConstraint>,
    /// The occurrences the user skipped, by key: tzdb-drift-immune, with no
    /// instant to resolve again. Omitted on the wire when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_keys: Vec<OccurrenceKey>,
    /// What to do when an occurrence is missed.
    pub catchup_policy: RoutineCatchupPolicy,
    /// Completion grace window in seconds. `None` = the spec default of 24h
    /// ([`crate::streak::DEFAULT_GRACE_WINDOW_S`]); clamped to
    /// [`crate::streak::MAX_GRACE_WINDOW_S`] on read. Absent on the wire when
    /// unset, so pre-streak fixtures still round-trip byte-identically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace_window_s: Option<u64>,
    /// Forgiveness rule (one missed occurrence per 30-day window does not reset
    /// the streak). Enabled by default; only the disabled case hits the wire.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub forgiveness_enabled: bool,
    /// The occurrences completed on time, by key, sorted by their text: what
    /// the streak is derived from ([`crate::streak`]), and what makes
    /// completing one twice count once. Membership is permanent (no GC), per
    /// `docs/08-features/recurrence-engine.md`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub streak_keys: Vec<OccurrenceKey>,
    /// Paused.
    #[serde(default)]
    pub paused: bool,
    /// Pause expiry, of any kind: while [`Self::paused`] is set, an
    /// occurrence before it is not generated, and one at or after it is.
    /// `all_day` ("pause until Monday") resumes at the start of that day in
    /// the reader's zone. `None` pauses until unpaused.
    #[serde(default, with = "crate::time::compat::option")]
    pub paused_until: Option<SunriseTime>,
    /// Archived.
    #[serde(default)]
    pub archived: bool,
    /// Tombstone.
    #[serde(default)]
    pub deleted: bool,
    /// What this routine does while a context shift is in force
    /// (ADR-0073 §3). Absent on the wire, and omitted when it is `pause`,
    /// so every routine that never changes it encodes as it did before
    /// `DOC_SCHEMA_V` 31; an op carrying another value uses the feature
    /// `routine.shift_policy`. An unknown value reads as `pause` and is
    /// written back verbatim.
    /// A null reads as `pause` too: it is what a `Patch` writes to put the
    /// field back to its absence.
    #[serde(
        default,
        skip_serializing_if = "ShiftPolicy::is_default_pause",
        deserialize_with = "null_as_pause"
    )]
    pub shift_policy: ShiftPolicy,
    /// Fields written by a newer `DOC_SCHEMA_V` that this build does not
    /// model, preserved verbatim and re-emitted. See [`crate::unknown`] and
    /// `docs/10-cross-cutting/protocol-versioning.md` §7.
    #[serde(flatten)]
    pub unknown: Unknowns,
}

/// Draft used by the UI when creating a Routine.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutineDraft {
    /// Task template.
    pub template: TaskTemplate,
    /// RRULE body (parsed from the user's input).
    pub rrule: RRule,
    /// IANA timezone: where the routine is set up, and the zone a zoned
    /// anchor is pinned to.
    pub timezone: String,
    /// The anchor: `floating` unless the user pinned a zone, in which case
    /// `zoned` in [`Self::timezone`], or `all_day` for a routine with no time
    /// of day. An instant means `zoned` in
    /// [`Self::timezone`] at its wall clock there ([`read_legacy_instant`]);
    /// any other kind is refused.
    pub starts_at: SunriseTime,
    /// Optional inclusive end (`floating` or `all_day`).
    pub ends_at: Option<SunriseTime>,
    /// Optional scheduling constraints.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scheduling_constraints: Vec<ScheduleConstraint>,
    /// Catchup policy.
    pub catchup_policy: RoutineCatchupPolicy,
    /// What it does while a context shift is in force.
    #[serde(default, skip_serializing_if = "ShiftPolicy::is_default_pause")]
    pub shift_policy: ShiftPolicy,
}

impl RoutineDraft {
    /// Validate the draft: title shape, timezone resolvability, constraint
    /// list, and `ends_at ≥ starts_at`.
    pub fn validate(&self) -> Result<(), ValidationError> {
        let _ = validate_title(
            &self.template.title,
            "routine.template.title",
            MAX_TASK_TITLE_LEN,
        )?;
        if jiff::tz::TimeZone::get(&self.timezone).is_err() {
            return Err(ValidationError::Field {
                field: "routine.timezone",
                constraint: "iana_timezone",
            });
        }
        validate_anchor(&self.starts_at, &self.timezone)?;
        validate_end(self.ends_at.as_ref(), &self.starts_at, &self.timezone)?;
        validate_constraint_list(&self.scheduling_constraints)?;
        validate_rule(&self.rrule)?;
        self.template
            .validate_deadlines(civil_of(&self.starts_at, &self.timezone))?;
        Ok(())
    }
}

/// A rule holds only parts of its own kind ([`RRule::check_kind`]).
fn validate_rule(rule: &RRule) -> Result<(), ValidationError> {
    rule.check_kind().map_err(|_| ValidationError::Field {
        field: "routine.rrule",
        constraint: "one_kind_of_rule",
    })
}

/// The wall-clock time an all-day occurrence is due at, and so the minute its
/// key names: the last of its day, which the day's occurrence is ahead until.
pub const ALL_DAY_DUE: civil::Time = civil::time(23, 59, 0, 0);

/// An anchor is `floating`, `all_day`, or `zoned` in the routine's own zone. An instant
/// is accepted and means what a legacy one does ([`read_legacy_instant`]):
/// `zoned` in the routine's zone at that instant's wall clock.
fn validate_anchor(anchor: &SunriseTime, timezone: &str) -> Result<(), ValidationError> {
    match anchor {
        SunriseTime::Floating { .. } | SunriseTime::Instant { .. } | SunriseTime::AllDay { .. } => {
            Ok(())
        }
        SunriseTime::Zoned { tz, .. } if tz == timezone => Ok(()),
        SunriseTime::Zoned { .. } => Err(ValidationError::Field {
            field: "routine.starts_at",
            constraint: "zone_is_timezone",
        }),
        SunriseTime::Unknown { .. } => Err(ValidationError::Field {
            field: "routine.starts_at",
            constraint: "floating_zoned_or_all_day",
        }),
    }
}

/// An end is not before the anchor, compared in civil space.
fn validate_end(
    end: Option<&SunriseTime>,
    anchor: &SunriseTime,
    timezone: &str,
) -> Result<(), ValidationError> {
    let Some(end) = end else {
        return Ok(());
    };
    let Some(start) = civil_of(anchor, timezone) else {
        return Ok(());
    };
    let before = match end {
        SunriseTime::AllDay { date } => *date < start.date(),
        SunriseTime::Unknown { .. } => false,
        _ => civil_of(end, timezone).is_some_and(|e| e < start),
    };
    if before {
        return Err(ValidationError::Field {
            field: "routine.ends_at",
            constraint: "after_starts_at",
        });
    }
    Ok(())
}

/// The wall-clock value of a routine time, read in the routine's civil
/// frame: its own civil value for a civil kind, an instant's wall clock in
/// `timezone` (the legacy reading), midnight of an all-day date.
fn civil_of(t: &SunriseTime, timezone: &str) -> Option<civil::DateTime> {
    match t {
        SunriseTime::Zoned { civil, .. } | SunriseTime::Floating { civil } => Some(*civil),
        SunriseTime::AllDay { date } => Some(date.to_datetime(civil::Time::midnight())),
        SunriseTime::Instant { at } => {
            let zone = TimeZone::get(timezone).unwrap_or(TimeZone::UTC);
            Some(at.to_zoned(zone).datetime())
        }
        SunriseTime::Unknown { .. } => None,
    }
}

/// How a bare instant written to a routine anchor, end or `UNTIL` before
/// `DOC_SCHEMA_V` 15 reads (#506, `docs/10-cross-cutting/time.md` §1): as
/// `zoned` at its wall-clock time in the routine's `timezone`, which is what
/// expansion always made of it, so an existing routine keeps firing when it
/// did. When `timezone` names no zone this build knows, as `floating` at the
/// instant's wall clock in UTC: there is no zone to pin it to, and UTC is the
/// frame the instant was written in. Any other value is returned unchanged.
#[must_use]
pub fn read_legacy_instant(t: SunriseTime, timezone: &str) -> SunriseTime {
    let SunriseTime::Instant { at } = t else {
        return t;
    };
    match TimeZone::get(timezone) {
        Ok(zone) => SunriseTime::zoned(at.to_zoned(zone).datetime(), timezone),
        Err(_) => SunriseTime::floating(at.to_zoned(TimeZone::UTC).datetime()),
    }
}

/// `end`, the end or the `UNTIL` of a routine anchored at `starts_at`, as that
/// routine reads it. One that is all day has no time of day to stop at, so an
/// end at a time is that whole day, on the wall clock the end names, and the
/// last day stays. Any other is unchanged.
#[must_use]
pub fn end_of_series(starts_at: &SunriseTime, end: SunriseTime, timezone: &str) -> SunriseTime {
    match civil_of(&end, timezone) {
        Some(civil) if starts_at.is_all_day() => SunriseTime::all_day(civil.date()),
        _ => end,
    }
}

/// Patch applied via `Command::UpdateRoutine`. `Some(None)` clears an optional
/// field; `None` leaves it unchanged (mirrors [`crate::task::TaskPatch`]).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RoutinePatch {
    /// Replace the task template.
    pub template: Option<TaskTemplate>,
    /// Replace the recurrence rule (triggers regeneration of future tasks).
    pub rrule: Option<RRule>,
    /// Replace the IANA timezone string.
    pub timezone: Option<String>,
    /// Replace the anchor (`floating`, `all_day`, or `zoned` in the routine's
    /// zone).
    /// A `floating` anchor unpins the routine; a `zoned` one pins it.
    pub starts_at: Option<SunriseTime>,
    /// Set/clear the inclusive end.
    pub ends_at: Option<Option<SunriseTime>>,
    /// Replace the whole scheduling-constraints list (LWW).
    pub scheduling_constraints: Option<Vec<ScheduleConstraint>>,
    /// Replace the catchup policy.
    pub catchup_policy: Option<RoutineCatchupPolicy>,
    /// Set/clear the streak grace window in seconds (`Some(None)` restores the
    /// 24h default). Clamped to [`crate::streak::MAX_GRACE_WINDOW_S`].
    pub grace_window_s: Option<Option<u64>>,
    /// Toggle the streak forgiveness rule.
    pub forgiveness_enabled: Option<bool>,
    /// Pause / unpause.
    pub paused: Option<bool>,
    /// Set/clear the pause expiry.
    pub paused_until: Option<Option<SunriseTime>>,
    /// Archive / unarchive.
    pub archived: Option<bool>,
    /// Replace the shift policy (ADR-0073 §3). Defaulted, so a patch
    /// persisted before the field existed still reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shift_policy: Option<ShiftPolicy>,
}

impl RoutinePatch {
    /// Validate the patch's individual fields.
    pub fn validate(&self) -> Result<(), ValidationError> {
        if let Some(t) = &self.template {
            let _ = validate_title(&t.title, "routine.template.title", MAX_TASK_TITLE_LEN)?;
        }
        if let Some(tz) = &self.timezone {
            if jiff::tz::TimeZone::get(tz).is_err() {
                return Err(ValidationError::Field {
                    field: "routine.timezone",
                    constraint: "iana_timezone",
                });
            }
        }
        if let Some(list) = &self.scheduling_constraints {
            validate_constraint_list(list)?;
        }
        if let Some(rule) = &self.rrule {
            validate_rule(rule)?;
        }
        if let Some(SunriseTime::Unknown { .. }) = &self.starts_at {
            return Err(ValidationError::Field {
                field: "routine.starts_at",
                constraint: "floating_zoned_or_all_day",
            });
        }
        if self
            .shift_policy
            .as_ref()
            .is_some_and(ShiftPolicy::is_unknown)
        {
            return Err(ValidationError::Field {
                field: "routine.shift_policy",
                constraint: "known_policy",
            });
        }
        Ok(())
    }
}

impl Routine {
    /// Read the times a build before `DOC_SCHEMA_V` 15 wrote as bare
    /// instants by [`read_legacy_instant`]: the anchor, the end and the
    /// rule's `UNTIL`. A routine that has none is unchanged.
    ///
    /// Decoding keeps the wire value as it arrived; this is what it means.
    /// Every reader that acts on a routine reads it through here: the
    /// engine's row writer and reader, and [`Routine::occurrences_in`].
    /// `paused_until` allows the instant kind, so it stays one.
    pub fn normalize_legacy_times(&mut self) {
        let tz = self.timezone.clone();
        self.starts_at = read_legacy_instant(self.starts_at.clone(), &tz);
        self.ends_at = self.ends_at.take().map(|t| read_legacy_instant(t, &tz));
        self.rrule.until = self.rrule.until.take().map(|t| read_legacy_instant(t, &tz));
    }

    /// [`Routine::normalize_legacy_times`], by value.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.normalize_legacy_times();
        self
    }

    /// Whether the routine repeats after it was last done rather than on a
    /// calendar (ADR-0082).
    #[must_use]
    pub fn repeats_after_completion(&self) -> bool {
        self.rrule.freq == Frequency::AfterCompletion
    }

    /// Whether the anchor follows the reader (`floating`).
    #[must_use]
    pub const fn is_floating(&self) -> bool {
        matches!(self.starts_at, SunriseTime::Floating { .. })
    }

    /// Whether each occurrence is a whole day, with no time of its own.
    #[must_use]
    pub const fn is_all_day(&self) -> bool {
        matches!(self.starts_at, SunriseTime::AllDay { .. })
    }

    /// Whether the occurrences are where the reader is, in whatever zone: the
    /// anchor is `floating` or `all_day`.
    #[must_use]
    pub const fn follows_reader(&self) -> bool {
        self.is_floating() || self.is_all_day()
    }

    /// The anchor's wall-clock time, read as [`Routine::normalize_legacy_times`]
    /// reads it, [`ALL_DAY_DUE`] of an all-day one's date; `None` for a kind
    /// this build does not know.
    #[must_use]
    pub fn anchor_civil(&self) -> Option<civil::DateTime> {
        match &self.starts_at {
            SunriseTime::AllDay { date } => Some(date.to_datetime(ALL_DAY_DUE)),
            at => civil_of(at, &self.timezone),
        }
    }

    /// The zone this routine's occurrences resolve in for a reader in
    /// `reader` (`docs/10-cross-cutting/time.md` §6): the anchor's own zone
    /// when it is `zoned`, the reader's when it is `floating`.
    ///
    /// A zoned anchor naming a zone this build does not know resolves in the
    /// reader's zone, as every such value does (time.md §3). A legacy instant
    /// anchor resolves in `timezone`, or the reader's when that does not
    /// resolve either.
    #[must_use]
    pub fn occurrence_zone(&self, reader: &TimeZone) -> TimeZone {
        match &self.starts_at {
            SunriseTime::Zoned { tz, .. } => TimeZone::get(tz).unwrap_or_else(|_| reader.clone()),
            SunriseTime::Instant { .. } => {
                TimeZone::get(&self.timezone).unwrap_or_else(|_| reader.clone())
            }
            _ => reader.clone(),
        }
    }

    /// The planned time of the occurrence keyed at wall-clock `civil`: of the
    /// anchor's kind (`docs/11-adr/0066-times-survive-travel.md` §1), so a
    /// floating routine's occurrence follows the reader, a zoned one's stays in
    /// its zone and an all-day one's is the day itself. Never an instant.
    #[must_use]
    pub fn occurrence_time(&self, civil: civil::DateTime) -> SunriseTime {
        match &self.starts_at {
            SunriseTime::Zoned { tz, .. } => SunriseTime::zoned(civil, tz.clone()),
            SunriseTime::Instant { .. } => SunriseTime::zoned(civil, self.timezone.clone()),
            SunriseTime::AllDay { .. } => SunriseTime::all_day(civil.date()),
            _ => SunriseTime::floating(civil),
        }
    }

    /// Move the routine to zone `tz`, keeping every wall-clock time it holds
    /// (`docs/11-adr/0066-times-survive-travel.md` §1): a zoned anchor, end
    /// or `UNTIL` in the old zone is re-pinned to `tz` at the same civil
    /// time, so "08:00 Los Angeles" becomes "08:00 New York", and no
    /// occurrence key changes. A floating anchor stays floating.
    pub fn rezone(&mut self, tz: String) {
        self.normalize_legacy_times();
        let old = std::mem::replace(&mut self.timezone, tz);
        let new = self.timezone.clone();
        let repin = |t: &mut SunriseTime| {
            if let SunriseTime::Zoned { tz: z, .. } = t {
                if *z == old {
                    z.clone_from(&new);
                }
            }
        };
        repin(&mut self.starts_at);
        if let Some(e) = self.ends_at.as_mut() {
            repin(e);
        }
        if let Some(u) = self.rrule.until.as_mut() {
            repin(u);
        }
    }

    /// The checks a draft's times get ([`RoutineDraft::validate`]), for a
    /// routine an edit produced: the anchor is `floating` or `zoned` in the
    /// routine's zone, and the end is not before it.
    ///
    /// # Errors
    /// [`ValidationError::Field`] naming the time that fails.
    pub fn validate_times(&self) -> Result<(), ValidationError> {
        let r = self.clone().normalized();
        validate_anchor(&r.starts_at, &r.timezone)?;
        validate_end(r.ends_at.as_ref(), &r.starts_at, &r.timezone)
    }

    /// The check a draft's deadlines get, for a routine an edit produced:
    /// neither is before the occurrence it belongs to.
    ///
    /// # Errors
    /// [`ValidationError::Field`] naming the offset that fails.
    pub fn validate_deadlines(&self) -> Result<(), ValidationError> {
        self.validate_deadlines_in(&self.template)
    }

    /// [`Routine::validate_deadlines`] of the deadlines `template` would give
    /// this routine's occurrences.
    ///
    /// # Errors
    /// [`ValidationError::Field`] naming the offset that fails.
    pub fn validate_deadlines_in(&self, template: &TaskTemplate) -> Result<(), ValidationError> {
        // An all-day occurrence starts with its day, so any time that day is
        // after it.
        let r = self.clone().normalized();
        template.validate_deadlines(civil_of(&r.starts_at, &r.timezone))
    }
}

/// Per-FREQ materialization horizon (per spec: DAILY=14d, WEEKLY=60d,
/// MONTHLY=180d, YEARLY=540d). Returned in days.
///
/// An unknown frequency, and one that repeats after completion, gets the
/// shortest: its rule expands to nothing, so a longer one would only be a
/// longer scan of nothing.
#[must_use]
pub fn materialization_horizon_days(freq: &Frequency) -> u32 {
    match freq {
        Frequency::Daily | Frequency::AfterCompletion | Frequency::Unknown(_) => 14,
        Frequency::Weekly => 60,
        Frequency::Monthly => 180,
        Frequency::Yearly => 540,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_id::EntityKind;

    /// An occurrence's draft carries the template's fields, its stream or
    /// none (ADR-0046 §1), and leaves what is per occurrence unset.
    #[test]
    fn an_occurrence_draft_carries_the_template() {
        let ctx = EntityRef::new(EntityKind::Context, [2; 16]);
        let stream = EntityRef::new(EntityKind::Stream, [3; 16]);
        let mut t = TaskTemplate {
            title: "Water the plants".into(),
            stream_id: Some(stream),
            contexts: vec![ctx],
            energy: None,
            priority: Some(2),
            estimated_duration_s: Some(600),
            body: None,
            target_offset: None,
            hard_due_offset: None,
            unknown: Unknowns::new(),
        };
        let d = t.to_draft(None);
        assert_eq!(d.title, "Water the plants");
        assert_eq!(d.stream_id, Some(stream));
        assert_eq!(d.contexts, vec![ctx]);
        assert_eq!(d.priority, Some(2));
        assert_eq!(d.estimated_duration_s, Some(600));
        assert!(d.planned_at.is_none() && d.hard_due_at.is_none());
        t.stream_id = None;
        assert_eq!(t.to_draft(None).stream_id, None);
    }
}
