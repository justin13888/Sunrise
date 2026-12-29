//! The reminder pipeline: candidates in, ordered intents out.

use super::policy::{apply_quiet_hours, lead_time_s, ReminderSettings};
use super::snooze::occurrence_token;
use crate::day_schedule::DaySchedule;
use crate::notify_catalog::deadline_fire_at;
use crate::time::SunriseTime;
use jiff::tz::TimeZone;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sunrise_id::EntityRef;

/// Which of the spec's notification sources an intent came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReminderKind {
    /// A Task's `scheduled_at`, minus the resolved lead time.
    Task,
    /// A Block's start, minus the resolved lead time.
    Block,
    /// A routine occurrence falling due and still undone.
    Routine,
}

/// One thing to schedule with the OS. A client turns each of these into a
/// local notification; nothing about it reaches the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReminderIntent {
    /// What the notification is about, and what a deep link opens.
    pub entity: EntityRef,
    /// Which source produced it.
    pub kind: ReminderKind,
    /// When to fire, after lead time and quiet hours.
    pub fire_at: Timestamp,
    /// The title to render. Already plaintext: this is computed on-device.
    pub title: String,
    /// The instant it would have fired at, when quiet hours moved it. `None`
    /// when nothing moved it, so a client can say "delayed from 06:15" only
    /// when that is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred_from: Option<Timestamp>,
    /// The time it was planned from: when the thing itself happens.
    pub at: SunriseTime,
    /// Which firing of it this is: [`occurrence_token`] of the time it was
    /// planned from. Changes when that time does, and not with the zone.
    pub occurrence: String,
    /// Which occurrence of a recurring Block, by its key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurrence_key: Option<String>,
}

impl ReminderIntent {
    /// Which reminder this is: the entity, the rule that produced it, and for
    /// a recurring Block which of its occurrences. Never its fire time
    /// (`docs/11-adr/0066-times-survive-travel.md` §5).
    ///
    /// A zone change moves a floating reminder's `fire_at` and leaves this
    /// alone, so a client keyed on it replaces the pending notification
    /// rather than keeping one at a stale wall clock beside the new one.
    #[must_use]
    pub fn identity(&self) -> (EntityRef, ReminderKind, Option<&str>) {
        (self.entity, self.kind, self.occurrence_key.as_deref())
    }
}

/// One candidate the engine hands the planner: a thing that happens at a time,
/// with whatever lead-time overrides apply to it.
#[derive(Debug, Clone)]
pub struct ReminderCandidate {
    /// The entity to remind about.
    pub entity: EntityRef,
    /// Which source it is.
    pub kind: ReminderKind,
    /// When the thing itself happens.
    pub at: SunriseTime,
    /// What to call it.
    pub title: String,
    /// Lead time set on the entity itself; top of the hierarchy.
    pub own_lead_s: Option<u32>,
    /// Lead time set on the owning Stream; the middle level.
    pub stream_lead_s: Option<u32>,
    /// Which occurrence of a recurring Block it is.
    pub occurrence_key: Option<String>,
}

/// Turn candidates into intents: resolve each one's lead time, subtract it,
/// drop anything outside `[since, horizon]`, apply quiet hours, and order by
/// fire time.
///
/// `since` is "now" for a caller that schedules what comes back as it is, and
/// earlier for one that may still move it: a reminder already due and held
/// for focus or snoozed is one of those. So is one that rang long before
/// `since` for a task that comes after it, by its lead time: it can still be
/// snoozed, so it is kept.
///
/// A task or a routine occurrence planned for a day has no time to count a
/// lead from. It fires when the deadline of that day does
/// ([`deadline_fire_at`]), in the morning of its planner day in `schedule`.
#[must_use]
pub fn plan_reminders(
    candidates: &[ReminderCandidate],
    since: Timestamp,
    horizon: Timestamp,
    tz: &TimeZone,
    schedule: &DaySchedule,
    settings: &ReminderSettings,
) -> Vec<ReminderIntent> {
    plan_reminders_reported(candidates, since, horizon, tz, schedule, settings).intents
}

/// What [`plan_reminders_reported`] planned, and what it could not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReminderPlan {
    /// What to schedule, as [`plan_reminders`] returns it.
    pub intents: Vec<ReminderIntent>,
    /// Candidates whose time has no instant for this reader, so nothing was
    /// scheduled for them (`docs/11-adr/0066-times-survive-travel.md` §3).
    /// A candidate outside the window or silenced by quiet hours is not here:
    /// those were planned, and the plan was "not now".
    pub unscheduled: Vec<UnscheduledReminder>,
}

/// One candidate [`plan_reminders_reported`] scheduled nothing for, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnscheduledReminder {
    /// What it is about.
    pub entity: EntityRef,
    /// Which source it is.
    pub kind: ReminderKind,
    /// Why its time has no instant.
    pub reason: crate::time::Unresolvable,
}

/// [`plan_reminders`], and the candidates it could not schedule.
///
/// A candidate whose time has no instant in `tz` is never given a stand-in
/// one: the epoch would fire it at once, and a far-future one would drop it
/// without a word. It is reported in [`ReminderPlan::unscheduled`] instead.
#[must_use]
pub fn plan_reminders_reported(
    candidates: &[ReminderCandidate],
    since: Timestamp,
    horizon: Timestamp,
    tz: &TimeZone,
    schedule: &DaySchedule,
    settings: &ReminderSettings,
) -> ReminderPlan {
    let mut plan = ReminderPlan::default();
    for c in candidates {
        let global = match c.kind {
            // "Block reminders: 15 min before (default)" — a different floor,
            // not a different hierarchy.
            ReminderKind::Block => settings.block_lead_s,
            ReminderKind::Task | ReminderKind::Routine => settings.default_lead_s,
        };
        let lead = lead_time_s(c.own_lead_s, c.stream_lead_s, global);
        let happens_at = match c.at.to_instant(tz) {
            Ok(at) => at,
            Err(reason) => {
                plan.unscheduled.push(UnscheduledReminder {
                    entity: c.entity,
                    kind: c.kind,
                    reason,
                });
                continue;
            }
        };
        let raw = if c.at.is_all_day() && c.kind != ReminderKind::Block {
            deadline_fire_at(schedule, &c.at, tz, lead, settings.morning_offset_s)
        } else {
            happens_at
                .as_second()
                .checked_sub(i64::from(lead))
                .and_then(|s| Timestamp::from_second(s).ok())
        };
        let Some(raw) = raw else {
            continue;
        };
        // The window is on the RAW fire time, before quiet hours: a
        // notification queued past the horizon is still this window's, and
        // dropping it here would lose it entirely.
        let last = if c.kind == ReminderKind::Block {
            raw
        } else {
            raw.max(happens_at)
        };
        if last < since || raw > horizon {
            continue;
        }
        let Some(fire_at) =
            apply_quiet_hours(&raw.to_zoned(tz.clone()), settings.quiet_hours.as_ref())
        else {
            continue;
        };
        plan.intents.push(ReminderIntent {
            entity: c.entity,
            kind: c.kind,
            fire_at,
            title: c.title.clone(),
            deferred_from: (fire_at != raw).then_some(raw),
            at: c.at.clone(),
            occurrence: occurrence_token(&c.at),
            occurrence_key: c.occurrence_key.clone(),
        });
    }
    plan.intents.sort_by(|a, b| {
        a.fire_at
            .cmp(&b.fire_at)
            .then_with(|| a.entity.cmp(&b.entity))
    });
    plan
}

#[cfg(test)]
mod tests {
    use super::super::policy::{QuietHoursPolicy, BLOCK_DEFAULT_LEAD_S};
    use super::super::test_support::{at_local, quiet, ts, DAY_MS};
    use super::*;
    use sunrise_id::EntityKind;

    // ---- planning ----

    fn candidate(n: u8, kind: ReminderKind, at_ms: i64) -> ReminderCandidate {
        ReminderCandidate {
            entity: EntityRef::new(EntityKind::Task, [n; 16]),
            kind,
            at: SunriseTime::instant(ts(at_ms)),
            title: format!("thing {n}"),
            own_lead_s: None,
            stream_lead_s: None,
            occurrence_key: None,
        }
    }

    #[test]
    fn a_task_reminder_fires_at_its_scheduled_time_by_default() {
        let at = 1_772_000_000_000;
        let out = plan_reminders(
            &[candidate(1, ReminderKind::Task, at)],
            ts(at - DAY_MS),
            ts(at + DAY_MS),
            &TimeZone::UTC,
            &DaySchedule::default(),
            &ReminderSettings::default(),
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].fire_at, ts(at));
        assert!(out[0].deferred_from.is_none());
    }

    #[test]
    fn a_block_reminder_defaults_to_fifteen_minutes_before() {
        let at = 1_772_000_000_000;
        let out = plan_reminders(
            &[candidate(1, ReminderKind::Block, at)],
            ts(at - DAY_MS),
            ts(at + DAY_MS),
            &TimeZone::UTC,
            &DaySchedule::default(),
            &ReminderSettings::default(),
        );
        assert_eq!(
            out[0].fire_at,
            ts(at - i64::from(BLOCK_DEFAULT_LEAD_S) * 1_000)
        );
    }

    /// `ReminderKind::Routine` is constructed nowhere else in the workspace,
    /// so nothing said which floor it falls back to. It is the device's
    /// `default_lead_s`, like a Task: only a Block gets the 15-minute floor.
    #[test]
    fn a_routine_reminder_falls_back_to_the_device_default_not_the_block_floor() {
        let at = 1_772_000_000_000;
        let settings = ReminderSettings {
            default_lead_s: 300,
            ..ReminderSettings::default()
        };
        assert_ne!(
            settings.default_lead_s, BLOCK_DEFAULT_LEAD_S,
            "the two floors must differ or this test cannot tell them apart"
        );
        let out = plan_reminders(
            &[
                candidate(1, ReminderKind::Routine, at),
                candidate(2, ReminderKind::Block, at),
            ],
            ts(at - DAY_MS),
            ts(at + DAY_MS),
            &TimeZone::UTC,
            &DaySchedule::default(),
            &settings,
        );
        assert_eq!(out.len(), 2);
        assert_eq!(
            out[0].fire_at,
            ts(at - i64::from(BLOCK_DEFAULT_LEAD_S) * 1_000),
            "the Block still uses its own 15-minute floor"
        );
        assert_eq!(out[0].kind, ReminderKind::Block);
        assert_eq!(
            out[1].fire_at,
            ts(at - 300_000),
            "the routine uses the device default, five minutes here"
        );
        assert_eq!(out[1].kind, ReminderKind::Routine);
    }

    #[test]
    fn the_hierarchy_beats_the_block_default() {
        let at = 1_772_000_000_000;
        let mut c = candidate(1, ReminderKind::Block, at);
        c.stream_lead_s = Some(60);
        let out = plan_reminders(
            &[c],
            ts(at - DAY_MS),
            ts(at + DAY_MS),
            &TimeZone::UTC,
            &DaySchedule::default(),
            &ReminderSettings::default(),
        );
        assert_eq!(out[0].fire_at, ts(at - 60_000));
    }

    #[test]
    fn anything_outside_the_window_is_left_out() {
        let at = 1_772_000_000_000;
        let out = plan_reminders(
            &[
                candidate(1, ReminderKind::Task, at - 10 * DAY_MS),
                candidate(2, ReminderKind::Task, at + 10 * DAY_MS),
                candidate(3, ReminderKind::Task, at + 1_000),
            ],
            ts(at),
            ts(at + DAY_MS),
            &TimeZone::UTC,
            &DaySchedule::default(),
            &ReminderSettings::default(),
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].entity, EntityRef::new(EntityKind::Task, [3u8; 16]));
    }

    /// One that rang before the window for a task that starts in it can still be
    /// snoozed, so it is kept. A block's cannot be put off for so long.
    #[test]
    fn a_reminder_long_past_is_kept_while_its_task_is_to_come() {
        let at = 1_772_000_000_000;
        let mut early = candidate(1, ReminderKind::Task, at + 1_000);
        early.own_lead_s = Some(10 * 86_400);
        let mut block = candidate(2, ReminderKind::Block, at + 1_000);
        block.stream_lead_s = Some(10 * 86_400);
        let mut gone = candidate(3, ReminderKind::Task, at - 1_000);
        gone.own_lead_s = Some(10 * 86_400);
        let out = plan_reminders(
            &[early, block, gone],
            ts(at),
            ts(at + DAY_MS),
            &TimeZone::UTC,
            &DaySchedule::default(),
            &ReminderSettings::default(),
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].entity, EntityRef::new(EntityKind::Task, [1u8; 16]));
        assert_eq!(out[0].fire_at, ts(at + 1_000 - 10 * DAY_MS));
    }

    /// `notifications.block_start.lead_s` is the block's floor (#1484).
    #[test]
    fn a_block_reminder_follows_its_own_lead_preference() {
        let at = 1_772_000_000_000;
        let settings = ReminderSettings {
            block_lead_s: 300,
            ..ReminderSettings::default()
        };
        let out = plan_reminders(
            &[
                candidate(1, ReminderKind::Block, at),
                candidate(2, ReminderKind::Task, at),
            ],
            ts(at - DAY_MS),
            ts(at + DAY_MS),
            &TimeZone::UTC,
            &DaySchedule::default(),
            &settings,
        );
        assert_eq!(
            out.iter().map(|i| i.fire_at).collect::<Vec<_>>(),
            [ts(at - 300_000), ts(at)]
        );
    }

    #[test]
    fn a_queued_reminder_reports_what_it_was_deferred_from() {
        // 06:15 UTC on 2026-03-04.
        let raw = at_local(6, 15).timestamp();
        let settings = ReminderSettings {
            quiet_hours: Some(quiet(QuietHoursPolicy::Queue)),
            ..ReminderSettings::default()
        };
        let out = plan_reminders(
            &[candidate(1, ReminderKind::Task, raw.as_millisecond())],
            raw - jiff::SignedDuration::from_hours(1),
            raw + jiff::SignedDuration::from_hours(1),
            &TimeZone::UTC,
            &DaySchedule::default(),
            &settings,
        );
        assert_eq!(out[0].fire_at, at_local(7, 0).timestamp());
        assert_eq!(out[0].deferred_from, Some(raw));
    }

    #[test]
    fn intents_come_back_ordered_by_fire_time() {
        let at = 1_772_000_000_000;
        let out = plan_reminders(
            &[
                candidate(1, ReminderKind::Task, at + 3_000),
                candidate(2, ReminderKind::Task, at + 1_000),
                candidate(3, ReminderKind::Task, at + 2_000),
            ],
            ts(at),
            ts(at + DAY_MS),
            &TimeZone::UTC,
            &DaySchedule::default(),
            &ReminderSettings::default(),
        );
        let order: Vec<_> = out.iter().map(|i| i.fire_at).collect();
        assert_eq!(order, vec![ts(at + 1_000), ts(at + 2_000), ts(at + 3_000)]);
    }
}
