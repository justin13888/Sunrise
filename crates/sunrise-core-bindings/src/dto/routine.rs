//! Routines and templates: what generates tasks on a schedule.

use sunrise_client_core::vocab::zone_or_utc;
use sunrise_domain::{
    CivilOffset, DerivedStreak, Energy, NoteBody, OccurrenceKey, RRule, Routine,
    RoutineCatchupPolicy, RoutineView, ScheduleConstraint, ShiftPolicy, SunriseTime, TaskTemplate,
};
use sunrise_id::EntityRef;

use super::{
    extra_in, extra_out, task::patch_field, time::legacy_instant, Constraint, Recurrence, TimeValue,
};

/// How long after its planned day an occurrence is due. See
/// [`sunrise_domain::CivilOffset`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DeadlineOffset {
    /// Days after the planned day; 0 is the day itself.
    pub days: u32,
    /// Minutes after midnight it is due at; none is by the end of the day.
    pub minute_of_day: Option<u32>,
    /// Fields this build does not know, opaque; hand it back unchanged. See
    /// the module docs.
    #[uniffi(default = None)]
    pub extra: Option<Vec<u8>>,
}

impl From<&CivilOffset> for DeadlineOffset {
    fn from(o: &CivilOffset) -> Self {
        let CivilOffset {
            days,
            time,
            unknown,
        } = o;
        Self {
            days: *days,
            minute_of_day: time.map(|t| {
                u32::from(t.hour().unsigned_abs()) * 60 + u32::from(t.minute().unsigned_abs())
            }),
            extra: extra_out(unknown),
        }
    }
}

impl From<DeadlineOffset> for CivilOffset {
    /// A minute past the end of the day is read as its last one.
    fn from(o: DeadlineOffset) -> Self {
        let time = o.minute_of_day.map(|m| {
            let m = i64::from(m.min(24 * 60 - 1));
            jiff::civil::Time::midnight().saturating_add(jiff::SignedDuration::from_mins(m))
        });
        Self {
            unknown: extra_in(o.extra.as_deref()),
            ..Self::new(o.days, time)
        }
    }
}

/// See [`sunrise_domain::TaskTemplate`].
#[derive(Debug, Clone, uniffi::Record)]
pub struct Template {
    /// Title of each generated task.
    pub title: String,
    /// Stream each generated task lands in.
    pub stream_id: EntityRef,
    /// Contexts each generated task carries.
    pub contexts: Vec<EntityRef>,
    /// Energy facet.
    pub energy: Option<Energy>,
    /// Priority 1..=5.
    pub priority: Option<u8>,
    /// Estimate, in seconds.
    pub estimated_duration_s: Option<u64>,
    /// Body.
    pub body: Option<NoteBody>,
    /// Fields this build does not know, opaque; hand it back unchanged. See
    /// the module docs.
    #[uniffi(default = None)]
    pub extra: Option<Vec<u8>>,
    /// The target each generated task gets, after its plan.
    #[uniffi(default = None)]
    pub target_offset: Option<DeadlineOffset>,
    /// The hard deadline each generated task gets, after its plan.
    #[uniffi(default = None)]
    pub hard_due_offset: Option<DeadlineOffset>,
}

impl From<&TaskTemplate> for Template {
    fn from(t: &TaskTemplate) -> Self {
        let TaskTemplate {
            title,
            stream_id,
            contexts,
            energy,
            priority,
            estimated_duration_s,
            body,
            target_offset,
            hard_due_offset,
            unknown,
        } = t;
        Self {
            title: title.clone(),
            stream_id: sunrise_domain::stream_key(*stream_id),
            contexts: contexts.clone(),
            energy: energy.clone(),
            priority: *priority,
            estimated_duration_s: *estimated_duration_s,
            body: body.clone(),
            extra: extra_out(unknown),
            target_offset: target_offset.as_ref().map(DeadlineOffset::from),
            hard_due_offset: hard_due_offset.as_ref().map(DeadlineOffset::from),
        }
    }
}

impl From<Template> for TaskTemplate {
    fn from(t: Template) -> Self {
        Self {
            title: t.title,
            // The legacy Inbox id means no stream (ADR-0046 §5).
            stream_id: sunrise_domain::home_stream(Some(t.stream_id)),
            contexts: t.contexts,
            energy: t.energy,
            priority: t.priority,
            estimated_duration_s: t.estimated_duration_s,
            body: t.body,
            target_offset: t.target_offset.map(CivilOffset::from),
            hard_due_offset: t.hard_due_offset.map(CivilOffset::from),
            unknown: extra_in(t.extra.as_deref()),
        }
    }
}

/// A routine's next occurrence. See [`sunrise_domain::DueOccurrence`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RoutineOccurrence {
    /// Its key, opaque: hand it back to a command that names the occurrence.
    pub key: String,
    /// When it is due, for this reader; the end of the day for one that is all
    /// day.
    pub at: jiff::Timestamp,
    /// Its task's id, which a change to this occurrence alone is an edit of.
    /// One further ahead than the routine makes tasks has none yet.
    pub task: EntityRef,
}

/// An occurrence ahead that is skipped. See
/// [`sunrise_domain::SkippedOccurrence`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SkippedRoutineOccurrence {
    /// Its key, opaque: hand it back to `UnskipRoutineOccurrence`.
    pub key: String,
    /// When it was due, for this reader.
    pub at: jiff::Timestamp,
    /// Whether a context shift skips it rather than the user. An un-skip
    /// gives back only the user's.
    pub by_shift: bool,
}

/// A routine and what follows from it now. See
/// [`sunrise_domain::RoutineView`].
#[derive(Debug, Clone, uniffi::Record)]
pub struct RoutineItem {
    /// Routine id.
    pub id: EntityRef,
    /// Creation time.
    pub created_at: jiff::Timestamp,
    /// Last-update time.
    pub updated_at: jiff::Timestamp,
    /// The task this generates.
    pub template: Template,
    /// The recurrence.
    pub rrule: Recurrence,
    /// IANA zone the routine was set up in, and the zone a pinned anchor is
    /// in.
    pub timezone: String,
    /// The anchor as an instant: [`Self::starts_at_time`] resolved in
    /// [`Self::timezone`]. Kept for clients built before #506.
    pub starts_at: jiff::Timestamp,
    /// The series end as an instant, resolved like `starts_at`.
    pub ends_at: Option<jiff::Timestamp>,
    /// Scheduling constraints applied to generated tasks.
    pub scheduling_constraints: Vec<Constraint>,
    /// Every occurrence key the user skipped, past ones included.
    /// [`Self::skipped`] is what can be given back.
    pub skipped_keys: Vec<String>,
    /// What to do with occurrences missed while offline.
    pub catchup_policy: RoutineCatchupPolicy,
    /// Current streak.
    pub streak_counter: i64,
    /// Last completion.
    pub last_completed_at: Option<jiff::Timestamp>,
    /// Grace window, in seconds.
    pub grace_window_s: Option<u64>,
    /// Whether a missed occurrence can be forgiven.
    pub forgiveness_enabled: bool,
    /// When the current streak began.
    pub streak_started_at: Option<jiff::Timestamp>,
    /// Forgivenesses used in the current window.
    pub forgivenesses_in_window: u32,
    /// Occurrence keys counted toward the streak.
    pub streak_keys: Vec<String>,
    /// Paused (generates nothing).
    pub paused: bool,
    /// Paused until this instant, resolved like `starts_at`.
    pub paused_until: Option<jiff::Timestamp>,
    /// Archived.
    pub archived: bool,
    /// Tombstoned.
    pub deleted: bool,
    /// The anchor with its kind: `floating` (follows the reader, the
    /// default), `zoned` (pinned) or `all_day` (no time of day). Always set by the core; when a client
    /// sets it on a routine it hands back, it wins over `starts_at`.
    #[uniffi(default = None)]
    pub starts_at_time: Option<TimeValue>,
    /// The series end with its kind (`floating` or `all_day`).
    #[uniffi(default = None)]
    pub ends_at_time: Option<TimeValue>,
    /// The pause expiry with its kind.
    #[uniffi(default = None)]
    pub paused_until_time: Option<TimeValue>,
    /// The last completion, with its kind (an instant).
    #[uniffi(default = None)]
    pub last_completed_at_time: Option<TimeValue>,
    /// What the routine does while a context shift is in force (ADR-0073
    /// §3). Always set by the core; absent reads as `pause`.
    #[uniffi(default = None)]
    pub shift_policy: Option<ShiftPolicy>,
    /// Its next occurrence; of a routine that repeats after completion, the
    /// open one, which may be past due. None while nothing is coming.
    #[uniffi(default = None)]
    pub next: Option<RoutineOccurrence>,
    /// The occurrences ahead that are skipped, soonest first.
    #[uniffi(default = [])]
    pub skipped: Vec<SkippedRoutineOccurrence>,
}

impl From<&RoutineView> for RoutineItem {
    fn from(v: &RoutineView) -> Self {
        let RoutineView {
            routine,
            streak,
            next,
            skipped,
        } = v;
        Self {
            next: next.as_ref().map(|n| RoutineOccurrence {
                key: n.key.as_str().to_owned(),
                at: n.at,
                task: routine.occurrence_task_id(&n.key),
            }),
            skipped: skipped
                .iter()
                .map(|o| SkippedRoutineOccurrence {
                    key: o.key.as_str().to_owned(),
                    at: o.at,
                    by_shift: o.by_shift,
                })
                .collect(),
            ..Self::with_streak(routine, streak)
        }
    }
}

/// A stored routine with nothing read about it now: no next occurrence, and
/// the streak as of its newest counted one.
impl From<&Routine> for RoutineItem {
    fn from(r: &Routine) -> Self {
        Self::with_streak(r, &r.derived_streak())
    }
}

impl RoutineItem {
    fn with_streak(r: &Routine, streak: &DerivedStreak) -> Self {
        let Routine {
            id,
            created_at,
            updated_at,
            template,
            rrule,
            timezone,
            starts_at,
            ends_at,
            scheduling_constraints,
            skipped_keys,
            catchup_policy,
            grace_window_s,
            forgiveness_enabled,
            streak_keys,
            paused,
            paused_until,
            archived,
            deleted,
            shift_policy,
            unknown: _,
        } = r;
        let DerivedStreak {
            streak_counter,
            last_completed_at,
            streak_started_at,
            forgivenesses_in_window,
        } = streak;
        let keys = |keys: &[OccurrenceKey]| keys.iter().map(|k| k.as_str().to_owned()).collect();
        Self {
            id: *id,
            created_at: *created_at,
            updated_at: *updated_at,
            template: Template::from(template),
            rrule: Recurrence::from(rrule),
            timezone: timezone.clone(),
            starts_at: legacy_instant(starts_at, timezone),
            ends_at: ends_at.as_ref().map(|t| legacy_instant(t, timezone)),
            scheduling_constraints: scheduling_constraints
                .iter()
                .map(Constraint::from)
                .collect(),
            skipped_keys: keys(skipped_keys),
            catchup_policy: catchup_policy.clone(),
            streak_counter: *streak_counter,
            last_completed_at: last_completed_at
                .as_ref()
                .map(|t| legacy_instant(t, timezone)),
            grace_window_s: *grace_window_s,
            forgiveness_enabled: *forgiveness_enabled,
            streak_started_at: *streak_started_at,
            forgivenesses_in_window: *forgivenesses_in_window,
            streak_keys: keys(streak_keys),
            paused: *paused,
            paused_until: paused_until.as_ref().map(|t| legacy_instant(t, timezone)),
            archived: *archived,
            deleted: *deleted,
            starts_at_time: Some(TimeValue::from(starts_at)),
            ends_at_time: ends_at.as_ref().map(TimeValue::from),
            paused_until_time: paused_until.as_ref().map(TimeValue::from),
            last_completed_at_time: last_completed_at.as_ref().map(TimeValue::from),
            shift_policy: Some(shift_policy.clone()),
            next: None,
            skipped: Vec::new(),
        }
    }
}

/// See [`sunrise_domain::RoutineDraft`].
#[derive(Debug, Clone, uniffi::Record)]
pub struct RoutineDraftIn {
    /// The task to generate.
    pub template: Template,
    /// The recurrence.
    pub rrule: Recurrence,
    /// IANA zone the routine is set up in, and the zone a pinned anchor is
    /// pinned to.
    pub timezone: String,
    /// Anchor as an instant. When [`Self::anchor`] is not set, the routine
    /// is `floating` at this instant's wall-clock time in [`Self::timezone`]:
    /// a routine whose client named no zone follows the traveller
    /// (ADR-0066 §1).
    pub starts_at: jiff::Timestamp,
    /// Series end as an instant, read as `floating` at its wall clock in
    /// `timezone` when [`Self::ends_at_time`] is not set.
    pub ends_at: Option<jiff::Timestamp>,
    /// Scheduling constraints for generated tasks.
    pub scheduling_constraints: Vec<Constraint>,
    /// What to do with occurrences missed while offline.
    pub catchup_policy: RoutineCatchupPolicy,
    /// The anchor with its kind: `floating`, `zoned` in `timezone` to pin it,
    /// or `all_day` for no time of day. Wins over `starts_at`.
    #[uniffi(default = None)]
    pub anchor: Option<TimeValue>,
    /// The series end with its kind (`floating` or `all_day`). Wins over
    /// `ends_at`.
    #[uniffi(default = None)]
    pub ends_at_time: Option<TimeValue>,
    /// What it does while a context shift is in force; unset pauses it.
    #[uniffi(default = None)]
    pub shift_policy: Option<ShiftPolicy>,
}

/// An instant's wall-clock time in `tz`, as a floating value: what a client
/// that sends an instant and a zone and no kind means by a routine time.
fn floating_in(at: jiff::Timestamp, tz: &str) -> SunriseTime {
    SunriseTime::floating(at.to_zoned(zone_or_utc(tz)).datetime())
}

impl From<RoutineDraftIn> for sunrise_domain::RoutineDraft {
    fn from(d: RoutineDraftIn) -> Self {
        let starts_at = d
            .anchor
            .map_or_else(|| floating_in(d.starts_at, &d.timezone), SunriseTime::from);
        let ends_at = d
            .ends_at_time
            .map(SunriseTime::from)
            .or_else(|| d.ends_at.map(|e| floating_in(e, &d.timezone)));
        Self {
            template: d.template.into(),
            rrule: d.rrule.into(),
            timezone: d.timezone,
            starts_at,
            ends_at,
            scheduling_constraints: d
                .scheduling_constraints
                .into_iter()
                .map(ScheduleConstraint::from)
                .collect(),
            catchup_policy: d.catchup_policy,
            shift_policy: d.shift_policy.unwrap_or_default(),
        }
    }
}

/// An edit to a routine. Split-optional, like [`TaskEdit`](super::TaskEdit).
#[derive(Debug, Clone, Default, uniffi::Record)]
pub struct RoutineEdit {
    /// Replace the whole template.
    #[uniffi(default = None)]
    pub template: Option<Template>,
    /// Replace the recurrence.
    #[uniffi(default = None)]
    pub rrule: Option<Recurrence>,
    /// New IANA zone.
    #[uniffi(default = None)]
    pub timezone: Option<String>,
    /// New anchor, as an instant: read as `zoned` in the routine's zone at
    /// its wall clock there. Prefer [`Self::set_starts_at_time`].
    #[uniffi(default = None)]
    pub starts_at: Option<jiff::Timestamp>,
    /// New series end.
    #[uniffi(default = None)]
    pub set_ends_at: Option<jiff::Timestamp>,
    /// Remove the series end.
    #[uniffi(default = false)]
    pub clear_ends_at: bool,
    /// Replace the constraint list.
    #[uniffi(default = None)]
    pub scheduling_constraints: Option<Vec<Constraint>>,
    /// New catch-up policy.
    #[uniffi(default = None)]
    pub catchup_policy: Option<RoutineCatchupPolicy>,
    /// New grace window, in seconds.
    #[uniffi(default = None)]
    pub set_grace_window_s: Option<u64>,
    /// Clear the grace window.
    #[uniffi(default = false)]
    pub clear_grace_window: bool,
    /// Enable or disable forgiveness.
    #[uniffi(default = None)]
    pub forgiveness_enabled: Option<bool>,
    /// Pause or resume.
    #[uniffi(default = None)]
    pub paused: Option<bool>,
    /// Pause until this instant.
    #[uniffi(default = None)]
    pub set_paused_until: Option<jiff::Timestamp>,
    /// Clear the pause deadline.
    #[uniffi(default = false)]
    pub clear_paused_until: bool,
    /// Archive or unarchive.
    #[uniffi(default = None)]
    pub archived: Option<bool>,
    /// New anchor with its kind: `floating` unpins the routine, `zoned` in
    /// its zone pins it, `all_day` gives up its time of day. Wins over `starts_at`.
    #[uniffi(default = None)]
    pub set_starts_at_time: Option<TimeValue>,
    /// New series end with its kind. Wins over `set_ends_at`.
    #[uniffi(default = None)]
    pub set_ends_at_time: Option<TimeValue>,
    /// New pause expiry with its kind (`all_day` for "until Monday"). Wins
    /// over `set_paused_until`.
    #[uniffi(default = None)]
    pub set_paused_until_time: Option<TimeValue>,
    /// How far the edit reaches; the routine when absent.
    #[uniffi(default = None)]
    pub scope: Option<RoutineScopeIn>,
    /// New shift policy (ADR-0073 §3). Anything but `pause` needs every
    /// device to support `routine.shift_policy`.
    #[uniffi(default = None)]
    pub shift_policy: Option<ShiftPolicy>,
}

/// How far a routine edit reaches; see [`sunrise_domain::RoutineScope`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum RoutineScopeIn {
    /// That occurrence's task only.
    This {
        /// The occurrence, by a key the core supplied.
        key: String,
    },
    /// The routine.
    All,
}

impl From<RoutineScopeIn> for sunrise_domain::RoutineScope {
    fn from(s: RoutineScopeIn) -> Self {
        match s {
            RoutineScopeIn::This { key } => Self::This { key: key.into() },
            RoutineScopeIn::All => Self::All,
        }
    }
}

impl From<RoutineEdit> for sunrise_domain::RoutinePatch {
    fn from(e: RoutineEdit) -> Self {
        let set_ends = e
            .set_ends_at_time
            .map(SunriseTime::from)
            .or_else(|| e.set_ends_at.map(Into::into));
        let set_pause = e
            .set_paused_until_time
            .map(SunriseTime::from)
            .or_else(|| e.set_paused_until.map(Into::into));
        Self {
            template: e.template.map(TaskTemplate::from),
            rrule: e.rrule.map(RRule::from),
            timezone: e.timezone,
            starts_at: e
                .set_starts_at_time
                .map(SunriseTime::from)
                .or_else(|| e.starts_at.map(Into::into)),
            ends_at: patch_field(set_ends, e.clear_ends_at),
            scheduling_constraints: e
                .scheduling_constraints
                .map(|l| l.into_iter().map(ScheduleConstraint::from).collect()),
            catchup_policy: e.catchup_policy,
            grace_window_s: patch_field(e.set_grace_window_s, e.clear_grace_window),
            forgiveness_enabled: e.forgiveness_enabled,
            paused: e.paused,
            paused_until: patch_field(set_pause, e.clear_paused_until),
            archived: e.archived,
            shift_policy: e.shift_policy,
        }
    }
}
