//! What there is to notify about: every scheduled kind of the catalog, read
//! into one list of [`Candidate`]s, each with the instant it is due before
//! any snooze, focus session or quiet hours move it.
//!
//! The list holds what is already due as well as what is to come. A held or
//! snoozed notification is due and has still to fire, and a delivered one is
//! left on screen only while its candidate is still here ([`super::plan`]).

use std::collections::BTreeSet;

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use sunrise_core::DeadlineCandidate;
use sunrise_domain::{
    brief_at, deadline_fire_at, occurrence_token, planner_date, wind_down_at, Brief, DaySchedule,
    FocusKind, NotificationAction, NotificationKind, ReminderIntent, ReminderKind, SunriseTime,
};
use sunrise_id::EntityRef;

use super::ledger::{NotificationLedger, NudgeRecord};
use super::policy::NotificationPolicy;
use super::{identifier, ClockStyle, IdentityNotice};

/// The morning brief's title.
pub const MORNING_TITLE: &str = "Good morning";
/// The morning brief's line when nothing needs a decision.
pub const MORNING_BODY: &str = "Plan your day";
/// The evening plan's title.
pub const EVENING_TITLE: &str = "Evening plan";
/// The evening plan's line.
pub const EVENING_BODY: &str = "Move what is open to tomorrow, or plan the week";
/// The triage nudge's title.
pub const TRIAGE_TITLE: &str = "Triage";
/// The wind-down's title.
pub const WIND_DOWN_TITLE: &str = "Time to wind down";
/// The weekly review's title.
pub const REVIEW_TITLE: &str = "Weekly review";
/// The weekly review's line.
pub const REVIEW_BODY: &str = "Look back on the week and plan the next";
/// A work session's end.
pub const FOCUS_OVER: &str = "Focus session over";
/// A break's end.
pub const BREAK_OVER: &str = "Break over";
/// What the body says for a time block.
pub const BLOCK_STARTING: &str = "Time block starting";

/// A focus session that is running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningSession {
    /// The session.
    pub id: EntityRef,
    /// The task it is on.
    pub task: EntityRef,
    /// That task's title, where this replica has it.
    pub title: String,
    /// Work or a break.
    pub kind: FocusKind,
    /// When it started.
    pub start: Timestamp,
    /// When it is planned to end; `None` for an open-ended one.
    pub end: Option<Timestamp>,
}

/// What a plan reads from the vault.
#[derive(Debug, Clone, Copy)]
pub(super) struct Sources<'a> {
    /// "Now".
    pub(super) now: Timestamp,
    /// The end of the window.
    pub(super) horizon: Timestamp,
    /// The reader's zone.
    pub(super) tz: &'a TimeZone,
    /// How a time is written in a body.
    pub(super) clock: ClockStyle,
    /// The day schedule.
    pub(super) schedule: &'a DaySchedule,
    /// [`sunrise_core::Core::reminder_plan`], planned with no quiet hours, so
    /// each `fire_at` is the instant it is due.
    pub(super) reminders: &'a [ReminderIntent],
    /// [`sunrise_core::Core::deadline_candidates`].
    pub(super) deadlines: &'a [DeadlineCandidate],
    /// The triage queue's task ids.
    pub(super) triage: &'a [EntityRef],
    /// The focus sessions running.
    pub(super) sessions: &'a [RunningSession],
}

/// One notification, before anything moves it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Candidate {
    pub(super) identifier: String,
    pub(super) kind: NotificationKind,
    /// Which firing of it this is ([`occurrence_token`], or a date).
    pub(super) occurrence: String,
    /// When it is due.
    pub(super) due: Timestamp,
    pub(super) title: String,
    pub(super) body: String,
    /// The client writes [`Self::title`] and [`Self::body`] from this.
    pub(super) notice: Option<IdentityNotice>,
    pub(super) entity: Option<EntityRef>,
    pub(super) subject: Option<String>,
    pub(super) count: Option<u32>,
    pub(super) link: String,
    pub(super) actions: Vec<NotificationAction>,
    /// The task's plan, for a task reminder: what its snooze may move.
    pub(super) plan: Option<SunriseTime>,
}

impl Candidate {
    pub(super) fn new(
        identifier: String,
        kind: NotificationKind,
        occurrence: String,
        due: Timestamp,
    ) -> Self {
        Self {
            identifier,
            kind,
            occurrence,
            due,
            title: String::new(),
            body: String::new(),
            notice: None,
            entity: None,
            subject: None,
            count: None,
            link: String::new(),
            actions: kind.actions().to_vec(),
            plan: None,
        }
    }

    pub(super) fn saying(mut self, title: &str, body: impl Into<String>) -> Self {
        title.clone_into(&mut self.title);
        self.body = body.into();
        self
    }

    pub(super) fn about(mut self, entity: EntityRef) -> Self {
        self.entity = Some(entity);
        self
    }

    pub(super) fn linked(mut self, link: impl Into<String>) -> Self {
        self.link = link.into();
        self
    }

    /// One of a kind that comes once a day or a week, under its date.
    fn dated(kind: NotificationKind, date: Date, due: Timestamp) -> Self {
        let date = date.to_string();
        Self::new(identifier(kind, None, Some(&date)), kind, date, due)
    }
}

/// Whether `kind` comes round by the day or the week, so that a newer one
/// delivered makes the older stale.
pub(super) const fn is_dated(kind: NotificationKind) -> bool {
    matches!(
        kind,
        NotificationKind::MorningBrief
            | NotificationKind::TriageNudge
            | NotificationKind::EveningPlan
            | NotificationKind::WindDown
            | NotificationKind::WeeklyReview
    )
}

/// A fingerprint of the triage queue: its task ids, in any order.
#[must_use]
pub fn triage_fingerprint(queue: &[EntityRef]) -> String {
    let ids: BTreeSet<String> = queue.iter().map(ToString::to_string).collect();
    format!(
        "{:016x}",
        ids.iter().fold(super::FNV_BASIS, |h, id| super::fnv(h, id))
    )
}

/// Every candidate of the kinds `policy` has on. Updates `ledger`'s nudge
/// records.
pub(super) fn candidates(
    policy: &NotificationPolicy,
    s: &Sources<'_>,
    ledger: &mut NotificationLedger,
) -> Vec<Candidate> {
    ledger.settle_nudge(s.now.as_millisecond());
    let mut out: Vec<Candidate> = s
        .reminders
        .iter()
        .filter(|i| policy.is_on(NotificationKind::of_reminder(i.kind)))
        .map(reminder)
        .collect();
    if policy.is_on(NotificationKind::Deadline) {
        out.extend(s.deadlines.iter().filter_map(|d| deadline(policy, d, s)));
    }
    if policy.is_on(NotificationKind::FocusEnd) {
        out.extend(s.sessions.iter().filter_map(focus_end));
    }
    morning(policy, s, ledger, &mut out);
    for date in days(s) {
        if policy.is_on(NotificationKind::EveningPlan) {
            let due = brief_at(
                s.schedule,
                date,
                s.tz,
                Brief::Evening,
                policy.evening_offset_s,
            );
            out.extend(due.ok().flatten().map(|due| {
                Candidate::dated(NotificationKind::EveningPlan, date, due)
                    .saying(EVENING_TITLE, EVENING_BODY)
                    .linked("sunrise://evening")
            }));
        }
        if policy.is_on(NotificationKind::WindDown) {
            let due = wind_down_at(s.schedule, date, s.tz, policy.wind_down_lead_s);
            out.extend(due.ok().flatten().map(|w| {
                Candidate::dated(NotificationKind::WindDown, date, w.fire_at)
                    .saying(WIND_DOWN_TITLE, "")
                    .linked("sunrise://evening")
            }));
        }
    }
    if policy.is_on(NotificationKind::WeeklyReview) {
        weekly_review(policy, s, &mut out);
    }
    out
}

/// The planner days a window reaches: from yesterday's, whose evening may
/// still be snoozed or on screen, to the horizon's.
fn days(s: &Sources<'_>) -> Vec<Date> {
    let first = planner_date(s.schedule, s.now, s.tz)
        .ok()
        .and_then(|d| d.yesterday().ok());
    let last = s.horizon.to_zoned(s.tz.clone()).date();
    std::iter::successors(first, |d| d.tomorrow().ok())
        .take_while(|d| *d <= last)
        .collect()
}

fn reminder(i: &ReminderIntent) -> Candidate {
    let kind = NotificationKind::of_reminder(i.kind);
    let mut c = Candidate::new(
        identifier(kind, Some(i.entity), i.occurrence_key.as_deref()),
        kind,
        i.occurrence.clone(),
        i.fire_at,
    )
    .about(i.entity);
    c.plan = (i.kind == ReminderKind::Task).then(|| i.at.clone());
    match i.kind {
        ReminderKind::Block => c
            .saying(&i.title, BLOCK_STARTING)
            .linked(format!("sunrise://entity/{}", i.entity)),
        ReminderKind::Task | ReminderKind::Routine => c
            .saying(&i.title, "")
            .linked(format!("sunrise://task/{}", i.entity)),
    }
}

fn deadline(
    policy: &NotificationPolicy,
    d: &DeadlineCandidate,
    s: &Sources<'_>,
) -> Option<Candidate> {
    let due = deadline_fire_at(
        s.schedule,
        &d.hard_due_at,
        s.tz,
        policy.deadline_lead_s,
        policy.morning_offset_s,
    )?;
    let body = match &d.hard_due_at {
        SunriseTime::AllDay { .. } => "Due today".to_owned(),
        timed => timed.resolve_in(s.tz).map_or_else(
            || "Due".to_owned(),
            |at| format!("Due {}", s.clock.format(at, s.tz)),
        ),
    };
    Some(
        Candidate::new(
            identifier(NotificationKind::Deadline, Some(d.task), None),
            NotificationKind::Deadline,
            occurrence_token(&d.hard_due_at),
            due,
        )
        .saying(&d.title, body)
        .about(d.task)
        .linked(format!("sunrise://task/{}", d.task)),
    )
}

/// A session's planned end. An open-ended one has none to announce.
fn focus_end(session: &RunningSession) -> Option<Candidate> {
    let end = session.end?;
    let mut c = Candidate::new(
        identifier(NotificationKind::FocusEnd, Some(session.id), None),
        NotificationKind::FocusEnd,
        end.as_millisecond().to_string(),
        end,
    )
    .about(session.id)
    .linked(format!("sunrise://entity/{}", session.id));
    if session.kind == FocusKind::Break {
        c.actions = c.kind.other_actions().to_vec();
        return Some(c.saying(BREAK_OVER, session.title.clone()));
    }
    Some(c.saying(FOCUS_OVER, session.title.clone()))
}

fn weekly_review(policy: &NotificationPolicy, s: &Sources<'_>, out: &mut Vec<Candidate>) {
    let Some((weekday, at)) = policy
        .cadence
        .as_ref()
        .and_then(|(day, at)| Some((day.to_jiff()?, *at)))
    else {
        return;
    };
    let week = SignedDuration::from_hours(8 * 24);
    let first = (s.now - week).to_zoned(s.tz.clone()).date();
    let last = s.horizon.to_zoned(s.tz.clone()).date();
    let dates = std::iter::successors(Some(first), |d| d.tomorrow().ok())
        .take_while(|d| *d <= last)
        .filter(|d| d.weekday() == weekday);
    out.extend(dates.filter_map(|date| {
        let due = date.to_datetime(at).to_zoned(s.tz.clone()).ok()?;
        Some(
            Candidate::dated(NotificationKind::WeeklyReview, date, due.timestamp())
                .saying(REVIEW_TITLE, REVIEW_BODY)
                .linked("sunrise://review"),
        )
    }));
}

/// "3 tasks need a decision".
fn needs_decision(n: usize) -> String {
    if n == 1 {
        "1 task needs a decision".to_owned()
    } else {
        format!("{n} tasks need a decision")
    }
}

/// The morning briefs, the queue folded into the next one when the nudge is
/// on; or, with the brief off, the next nudge alone, at most once a day and
/// only for a queue that changed since the last one.
///
/// Only the next brief says how many tasks wait: what the queue will hold a
/// week from now is not known today.
fn morning(
    policy: &NotificationPolicy,
    s: &Sources<'_>,
    ledger: &mut NotificationLedger,
    out: &mut Vec<Candidate>,
) {
    let brief_on = policy.is_on(NotificationKind::MorningBrief);
    let nudge_on = policy.is_on(NotificationKind::TriageNudge) && !s.triage.is_empty();
    let days = days(s).into_iter().filter_map(|date| {
        let due = brief_at(
            s.schedule,
            date,
            s.tz,
            Brief::Morning,
            policy.morning_offset_s,
        )
        .ok()??;
        Some((date, due))
    });
    let count = u32::try_from(s.triage.len()).unwrap_or(u32::MAX);
    if brief_on {
        ledger.nudge_planned = None;
        let mut next_is_named = false;
        for (date, due) in days {
            let mut c = Candidate::dated(NotificationKind::MorningBrief, date, due)
                .saying(MORNING_TITLE, MORNING_BODY)
                .linked("sunrise://morning");
            if nudge_on && !next_is_named {
                c.body = needs_decision(s.triage.len());
                c.count = Some(count);
                c.actions = c.kind.other_actions().to_vec();
            }
            next_is_named |= due >= s.now;
            out.push(c);
        }
        return;
    }
    if !nudge_on {
        ledger.nudge_planned = None;
        return;
    }
    let days: Vec<(Date, Timestamp)> = days.collect();
    let nudge = |date: Date, due: Timestamp| {
        let mut c = Candidate::dated(NotificationKind::TriageNudge, date, due)
            .saying(TRIAGE_TITLE, needs_decision(s.triage.len()))
            .linked("sunrise://triage");
        c.count = Some(count);
        c
    };
    // The one on screen stands while the queue has anything in it.
    if let Some(last) = &ledger.nudged {
        let shown = days.iter().find(|(d, due)| *d == last.date && *due < s.now);
        out.extend(shown.map(|(date, due)| nudge(*date, *due)));
    }
    // One handed over and held past its own time is still today's.
    let held = ledger
        .nudge_planned
        .take()
        .filter(|n| n.fire_at_ms > s.now.as_millisecond())
        .map(|n| n.date);
    let next = days
        .iter()
        .find(|(date, due)| Some(*date) == held || *due >= s.now);
    let Some((date, due)) = next.copied() else {
        return;
    };
    let fingerprint = triage_fingerprint(s.triage);
    let seen = ledger
        .nudged
        .as_ref()
        .is_some_and(|n| n.date == date || n.fingerprint == fingerprint);
    if seen {
        return;
    }
    out.push(nudge(date, due));
    // Its fire time is written once it is placed.
    ledger.nudge_planned = Some(NudgeRecord {
        date,
        fingerprint,
        fire_at_ms: due.as_millisecond(),
    });
}
