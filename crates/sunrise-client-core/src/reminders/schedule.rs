//! One re-plan against a live vault: everything the plan reads, the plan, and
//! what the OS must change.

use std::collections::{BTreeMap, BTreeSet};

use jiff::tz::TimeZone;
use jiff::Timestamp;
use sunrise_core::{Core, CoreError, DeadlineCandidate, Query, QueryResult};
use sunrise_domain::{
    occurrence_token, plan_reminders, DaySchedule, FocusWindow, NotificationKind,
    ReminderCandidate, ReminderIntent, ReminderKind, ReminderSettings, Snooze, SnoozeKey,
    UnscheduledReminder,
};
use sunrise_id::EntityRef;

use super::alerts::{raise_alerts, removal_alert, AlertInputs, SyncHealth};
use super::plan::{extended, place_all, snoozed, stale, Placement};
use super::policy::{notification_policy, NotificationPolicy};
use super::sources::{candidates, Candidate, RunningSession, Sources};
use super::{
    reconcile, Changes, ClockStyle, DeliveredNotification, NotificationLedger, PendingNotification,
    PlannedNotification, ALERT_PREFIX, MAX_SCHEDULED, PREFIX,
};

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// How far ahead to plan, in days, tried in order until the OS limit is
/// filled. A month of briefs alone fills it, so the year is read only by a
/// vault with few reminders and the daily kinds off.
const WINDOWS_DAYS: [u64; 2] = [32, 366];

/// How far back a reminder already due is still read: one held or snoozed is
/// yet to fire, and one on screen stands while its candidate is here. A snoozed
/// task counts from the snooze, however long ago it was due.
const LOOK_BACK_MS: u64 = 7 * DAY_MS;

/// What a client knows that the vault does not.
#[derive(Debug, Clone)]
pub struct ScheduleRequest {
    /// "Now", from the core's clock.
    pub now_ms: u64,
    /// Whether the OS lets this app schedule notifications at all. `false`
    /// plans nothing and withdraws what is held.
    pub authorized: bool,
    /// The Focus filter in force; see [`crate::focus`].
    pub focus_scope: Option<BTreeSet<EntityRef>>,
    /// What the OS is holding, read back.
    pub pending: Vec<PendingNotification>,
    /// What is still on screen, read back. Empty where the OS cannot say.
    pub delivered: Vec<DeliveredNotification>,
    /// How wall-clock times are written in a body.
    pub clock: ClockStyle,
    /// What this device has already shown; see [`super::NotificationLedger`].
    /// The updated one comes back in [`Schedule::ledger`], to be kept.
    pub ledger: NotificationLedger,
    /// Whether the OS says the device has a network, for the stall rule.
    pub network_available: bool,
}

/// One re-plan's answer.
#[derive(Debug, Clone)]
pub struct Schedule {
    /// What the OS should hold, earliest first, every scheduled kind.
    pub planned: Vec<PlannedNotification>,
    /// What to do to make it so.
    pub changes: Changes,
    /// On-event alerts to post now, each once: hand each to the OS (at its
    /// `fire_at_ms`, which quiet hours may have moved) and never cancel it.
    pub alerts: Vec<PlannedNotification>,
    /// The ledger after this plan. Keep it once the alerts are posted, and
    /// pass it to the next plan.
    pub ledger: NotificationLedger,
    /// The preferences it was planned under.
    pub policy: NotificationPolicy,
    /// Reminders the plan could not place, and why
    /// (`docs/11-adr/0066-times-survive-travel.md` §3).
    pub unscheduled: Vec<UnscheduledReminder>,
    /// Whether the reader's zone is a stand-in, so a floating reminder may
    /// be at the wrong wall clock.
    pub zone_unknown: bool,
    /// Whether the account removed this device, so nothing is planned and
    /// nothing may name a task here.
    pub device_removed: bool,
}

/// Everything a plan reads from the vault, once.
pub(super) struct Inputs {
    pub(super) now: Timestamp,
    pub(super) horizon: Timestamp,
    pub(super) tz: TimeZone,
    pub(super) clock: ClockStyle,
    pub(super) policy: NotificationPolicy,
    pub(super) schedule: DaySchedule,
    pub(super) reminders: Vec<ReminderIntent>,
    pub(super) unscheduled: Vec<UnscheduledReminder>,
    pub(super) deadlines: Vec<DeadlineCandidate>,
    pub(super) triage: Vec<EntityRef>,
    pub(super) sessions: Vec<RunningSession>,
    pub(super) snoozes: BTreeMap<SnoozeKey, Snooze>,
}

impl Inputs {
    /// What there is to notify about, as the vault has it.
    pub(super) fn candidates(&self, ledger: &mut NotificationLedger) -> Vec<Candidate> {
        candidates(
            &self.policy,
            &Sources {
                now: self.now,
                horizon: self.horizon,
                tz: &self.tz,
                clock: self.clock,
                schedule: &self.schedule,
                reminders: &self.reminders,
                deadlines: &self.deadlines,
                triage: &self.triage,
                sessions: &self.sessions,
            },
            ledger,
        )
    }

    /// The running sessions as the focus rule reads them.
    fn windows(&self) -> Vec<FocusWindow> {
        self.sessions
            .iter()
            .map(|s| FocusWindow {
                start: s.start,
                end: extended(s, &self.snoozes),
            })
            .collect()
    }
}

/// Read everything a plan of `now_ms..=horizon_ms` needs.
pub(super) async fn read_inputs(
    core: &Core,
    policy: NotificationPolicy,
    now_ms: u64,
    horizon_ms: u64,
    clock: ClockStyle,
) -> Result<Inputs, CoreError> {
    // Due instants: quiet hours are applied where focus is, after both the
    // snoozes and what the focus session holds.
    let due = ReminderSettings {
        quiet_hours: None,
        ..policy.reminders.clone()
    };
    let since = now_ms.saturating_sub(LOOK_BACK_MS);
    let mut plan = core.reminder_plan(since, horizon_ms, &due)?;
    let snoozes = core.snoozes()?;
    let QueryResult::DaySchedule(day) = core.query(Query::DaySchedule { at_ms: now_ms }).await?
    else {
        return Err(unexpected("day schedule"));
    };
    let beyond = snoozed_beyond(&snoozes, &plan.intents, since);
    if !beyond.is_empty() {
        let old = snoozed_tasks(core, &beyond).await;
        plan.intents.extend(plan_reminders(
            &old,
            crate::vocab::instant_at(0),
            crate::vocab::instant_at(horizon_ms),
            &core.reader_zone(),
            &day.schedule,
            &due,
        ));
    }
    Ok(Inputs {
        now: crate::vocab::instant_at(now_ms),
        horizon: crate::vocab::instant_at(horizon_ms),
        tz: core.reader_zone(),
        clock,
        policy,
        schedule: day.schedule,
        reminders: plan.intents,
        unscheduled: plan.unscheduled,
        deadlines: core.deadline_candidates()?,
        triage: triage_queue(core).await?,
        sessions: running_sessions(core).await?,
        snoozes,
    })
}

/// The tasks whose reminder was snoozed to a time after `since_ms`, and that
/// `read` does not have at the firing snoozed: one that was due longer ago, or
/// that is done or moved. Each is one task to look up, and most plans have none.
fn snoozed_beyond<'a>(
    snoozes: &'a BTreeMap<SnoozeKey, Snooze>,
    read: &[ReminderIntent],
    since_ms: u64,
) -> Vec<(EntityRef, &'a str)> {
    snoozes
        .iter()
        .filter(|(key, z)| {
            key.kind == NotificationKind::TaskReminder && z.until_ms >= since_ms.cast_signed()
        })
        .filter_map(|(key, z)| Some((key.entity?, z.of.as_str())))
        .filter(|(id, of)| !read.iter().any(|i| i.entity == *id && i.occurrence == *of))
        .collect()
}

/// What to remind of for each of `firings` that is still an open task's.
async fn snoozed_tasks(core: &Core, firings: &[(EntityRef, &str)]) -> Vec<ReminderCandidate> {
    let mut out = Vec::new();
    for (id, of) in firings {
        // One that another device wrote can be ahead of its task.
        let Ok(QueryResult::Task(t)) = core.query(Query::EntityById(*id)).await else {
            continue;
        };
        let Some(at) = t
            .planned_at
            .clone()
            .filter(|at| t.is_open() && t.routine_id.is_none() && occurrence_token(at) == *of)
        else {
            continue;
        };
        let stream_lead_s = match t.stream_id {
            Some(stream) => match core.query(Query::EntityById(stream)).await {
                Ok(QueryResult::Stream(s)) => s.reminder_lead_s,
                _ => None,
            },
            None => None,
        };
        out.push(ReminderCandidate {
            entity: t.id,
            kind: ReminderKind::Task,
            at,
            title: t.title.clone(),
            own_lead_s: t.reminder_lead_s,
            stream_lead_s,
            occurrence_key: None,
        });
    }
    out
}

/// Re-plan this device's notifications against `core` and say what the OS
/// must change.
///
/// Safe to call on every change batch and every clock or zone change: the
/// plan is read again in the reader's zone each time, so a floating reminder
/// moves to its wall clock in the new zone under the same identifier, and an
/// unchanged plan reconciles to nothing.
///
/// Three ways it ends with nothing planned are not failures: the OS refused
/// permission, this device's switch is off, and the account removed this
/// device. Each withdraws whatever is held. Security alerts are posted with
/// the switch off too; a removed device posts its removal and nothing else.
///
/// The soonest [`MAX_SCHEDULED`] are planned, less the alerts the OS is still
/// holding, so nothing far off ever takes the place of something near.
///
/// # Errors
///
/// A failed read of the vault.
pub async fn schedule(core: &Core, mut req: ScheduleRequest) -> Result<Schedule, CoreError> {
    let removal = removal_alert(core.device_id(), crate::vocab::instant_at(req.now_ms));
    if core.this_device_removed()? {
        return quieted(core, req, removal).await;
    }
    // Reinstated, if it was ever removed: that alert is no longer true, and a
    // second removal is news again.
    req.ledger.posted.remove(&removal.identifier);
    let says_so = req
        .delivered
        .iter()
        .any(|d| d.identifier == removal.identifier);
    let mut s = plan_every_kind(core, req).await?;
    if says_so {
        s.changes.clear.push(removal.identifier);
    }
    Ok(s)
}

/// The schedule of a device the account removed: nothing, everything held or
/// shown taken down, and `removal` posted once.
async fn quieted(
    core: &Core,
    req: ScheduleRequest,
    removal: PlannedNotification,
) -> Result<Schedule, CoreError> {
    let mut ledger = req.ledger;
    ledger.quieted(req.now_ms);
    let changes = all_but(&removal.identifier, &req.pending, &req.delivered);
    let says_so = req.authorized && ledger.posted.insert(removal.identifier.clone());
    Ok(Schedule {
        planned: Vec::new(),
        changes,
        alerts: says_so.then_some(removal).into_iter().collect(),
        ledger,
        policy: read_policy(core).await?,
        unscheduled: Vec::new(),
        zone_unknown: core.zone_unknown(),
        device_removed: true,
    })
}

/// [`schedule`] on a device that is the account's.
async fn plan_every_kind(core: &Core, req: ScheduleRequest) -> Result<Schedule, CoreError> {
    let policy = read_policy(core).await?;
    let mut ledger = req.ledger;
    let now = crate::vocab::instant_at(req.now_ms);
    let tz = core.reader_zone();

    let mut windows = Vec::new();
    let mut planned = Vec::new();
    let mut unscheduled = Vec::new();
    let mut clear = Vec::new();
    if req.authorized && policy.enabled {
        let held_alerts = req
            .pending
            .iter()
            .filter(|p| p.identifier.starts_with(ALERT_PREFIX))
            .count();
        let limit = MAX_SCHEDULED.saturating_sub(held_alerts);
        let before = ledger;
        let mut after = before.clone();
        for days in WINDOWS_DAYS {
            after = before.clone();
            let horizon_ms = req.now_ms.saturating_add(days * DAY_MS);
            let inputs =
                read_inputs(core, policy.clone(), req.now_ms, horizon_ms, req.clock).await?;
            let all: Vec<(Candidate, bool)> = inputs
                .candidates(&mut after)
                .into_iter()
                .map(|c| snoozed(c, &inputs.snoozes, now))
                .collect();
            clear = stale(&all, &req.delivered, now);
            windows = inputs.windows();
            let audible = under_focus_filter(core, req.focus_scope.as_ref(), all).await;
            planned = place_all(
                audible,
                &Placement {
                    now,
                    horizon: inputs.horizon,
                    tz: &tz,
                    clock: req.clock,
                    quiet: policy.reminders.quiet_hours.as_ref(),
                    sessions: &windows,
                },
                &mut after,
            );
            unscheduled = inputs.unscheduled;
            if planned.len() >= limit {
                planned.truncate(limit);
                break;
            }
        }
        ledger = after;
    } else {
        ledger.quieted(req.now_ms);
    }

    let wants_shared =
        req.authorized && policy.enabled && policy.is_on(NotificationKind::SharedChange);
    if !wants_shared && ledger.shared_seen_ms.is_some() {
        // What a stream changed while nobody wanted to hear it is not told
        // in one burst when they do.
        ledger.shared_seen_ms = Some(req.now_ms);
    }
    let alerts = if req.authorized {
        let events = core.security_events()?;
        let sync = sync_health(core, req.network_available).await?;
        let shared = match ledger.shared_seen_ms {
            Some(after) if wants_shared => core.shared_changes(after)?,
            _ => Vec::new(),
        };
        raise_alerts(
            &policy,
            &AlertInputs {
                now,
                tz: &tz,
                zone: tz.iana_name().filter(|_| !core.zone_unknown()),
                events: &events,
                sync: Some(sync),
                shared: &shared,
                sessions: &windows,
            },
            &mut ledger,
        )
    } else {
        Vec::new()
    };

    // An alert held for quiet hours waits with the OS as well.
    let waiting = alerts
        .iter()
        .filter(|a| a.fire_at_ms > now.as_millisecond())
        .count();
    planned.truncate(MAX_SCHEDULED.saturating_sub(waiting));
    ledger.hand_over(&planned, now);

    let mut changes = reconcile(&planned, &req.pending);
    changes.clear = clear;
    Ok(Schedule {
        planned,
        changes,
        alerts,
        ledger,
        policy,
        unscheduled,
        zone_unknown: core.zone_unknown(),
        device_removed: false,
    })
}

/// Take down everything of this app's the OS holds or shows, posted alerts
/// included, but the one named `kept`.
fn all_but(
    kept: &str,
    pending: &[PendingNotification],
    delivered: &[DeliveredNotification],
) -> Changes {
    let goes = |id: &&String| id.starts_with(PREFIX) && *id != kept;
    Changes {
        cancel: pending
            .iter()
            .map(|p| &p.identifier)
            .filter(goes)
            .cloned()
            .collect(),
        clear: delivered
            .iter()
            .map(|d| &d.identifier)
            .filter(goes)
            .cloned()
            .collect(),
        ..Changes::default()
    }
}

/// What the OS Focus filter `scope` leaves audible: everything about no
/// stream, and what is filed in a picked one.
async fn under_focus_filter(
    core: &Core,
    scope: Option<&BTreeSet<EntityRef>>,
    all: Vec<(Candidate, bool)>,
) -> Vec<(Candidate, bool)> {
    if scope.is_none() {
        return all;
    }
    let filed = |c: &Candidate| {
        c.entity
            .filter(|_| !matches!(c.kind, NotificationKind::FocusEnd))
    };
    let entities: BTreeSet<EntityRef> = all.iter().filter_map(|(c, _)| filed(c)).collect();
    let streams = streams_of(core, entities).await;
    crate::focus::scoping_by(all, scope, |(c, _)| {
        filed(c).and_then(|e| streams.get(&e).copied())
    })
}

/// The focus sessions running, with the title of the task each is on.
async fn running_sessions(core: &Core) -> Result<Vec<RunningSession>, CoreError> {
    let QueryResult::FocusSessions(rows) = core.query(Query::RunningFocusSessions).await? else {
        return Err(unexpected("running focus sessions"));
    };
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let s = r.session.start;
        let title = match core.query(Query::EntityById(s.task_id)).await {
            Ok(QueryResult::Task(t)) => t.title,
            _ => String::new(),
        };
        let end = s.planned_ms.and_then(|ms| {
            let length = jiff::SignedDuration::from_millis(i64::try_from(ms).ok()?);
            s.started_at.checked_add(length).ok()
        });
        out.push(RunningSession {
            id: s.id,
            task: s.task_id,
            title,
            kind: s.kind,
            start: s.started_at,
            end,
        });
    }
    Ok(out)
}

/// The triage queue's task ids, in its order.
async fn triage_queue(core: &Core) -> Result<Vec<EntityRef>, CoreError> {
    let QueryResult::Triage(rows) = core.query(Query::Triage).await? else {
        return Err(unexpected("triage"));
    };
    Ok(rows.iter().map(|r| r.task.id).collect())
}

/// Sync on this device, for the stall rule.
async fn sync_health(core: &Core, network_available: bool) -> Result<SyncHealth, CoreError> {
    let QueryResult::SyncStatus(status) = core.query(Query::SyncStatus).await? else {
        return Err(unexpected("sync status"));
    };
    Ok(SyncHealth {
        state: status.state,
        oldest_unacked_ms: core.oldest_unacked_ms()?,
        network_available,
    })
}

/// This device's [`NotificationPolicy`], from the vault's preferences.
///
/// # Errors
///
/// A failed read of the vault.
pub async fn read_policy(core: &Core) -> Result<NotificationPolicy, CoreError> {
    let QueryResult::Preferences(prefs) = core.query(Query::Preferences).await? else {
        return Err(unexpected("preferences"));
    };
    Ok(notification_policy(&prefs))
}

/// The stream each entity is filed in: a task's own, a routine's template's,
/// a block's own, and the legacy Inbox reference for none
/// ([`sunrise_domain::stream_key`]). A read that fails leaves the entity
/// out, which [`crate::focus::allows`] lets through. Read only while a Focus
/// filter is on.
async fn streams_of(core: &Core, entities: BTreeSet<EntityRef>) -> BTreeMap<EntityRef, EntityRef> {
    let mut streams = BTreeMap::new();
    for entity in entities {
        let stream = match core.query(Query::EntityById(entity)).await {
            Ok(QueryResult::Task(t)) => Some(t.stream_id),
            Ok(QueryResult::Routine(r)) => Some(r.template.stream_id),
            Ok(QueryResult::Blocks(rows)) => rows.first().map(|r| r.block.stream_id),
            _ => None,
        }
        // No stream is filed under the legacy Inbox reference, which a
        // Focus filter picks to mean "no stream".
        .map(sunrise_domain::stream_key);
        if let Some(stream) = stream {
            streams.insert(entity, stream);
        }
    }
    streams
}

fn unexpected(what: &str) -> CoreError {
    CoreError::Engine(sunrise_core::EngineError::Invalid(format!(
        "{what} read returned another shape"
    )))
}

#[cfg(test)]
mod tests;
