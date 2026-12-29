//! The plan without a vault: what each kind says and when.

use super::plan::{extended, place_all, snoozed, stale, Placement};
use super::sources::{candidates, Candidate, Sources};
use super::*;
use jiff::civil::{self, time};
use jiff::SignedDuration;
use sunrise_core::DeadlineCandidate;
use sunrise_domain::{
    occurrence_token, plan_reminders, DaySchedule, DayWindow, FocusKind, FocusWindow, PrefScope,
    PrefSource, PrefValue, ReminderCandidate, ReminderKind, ResolvedPref, Snooze, SnoozeKey,
    SunriseTime,
};
use sunrise_id::EntityKind;

mod holds;
mod identity;

fn ts(s: &str) -> Timestamp {
    s.parse().expect(s)
}

fn ms(s: &str) -> i64 {
    ts(s).as_millisecond()
}

fn task(n: u8) -> EntityRef {
    EntityRef::new(EntityKind::Task, [n; 16])
}

fn set(key: &'static str, value: PrefValue) -> ResolvedPref {
    ResolvedPref {
        key,
        scope: PrefScope::VaultOverridable,
        value: Some(value),
        source: PrefSource::Overlay,
        vault_set: false,
    }
}

fn off(key: &'static str) -> ResolvedPref {
    set(key, PrefValue::Bool(false))
}

const NO_BRIEF: &str = "notifications.morning_brief.enabled";
const NO_EVENING: &str = "notifications.evening_plan.enabled";

/// Wake 07:00, sleep 23:00 every day.
fn day() -> DaySchedule {
    DaySchedule {
        weekday: [DayWindow::new(time(7, 0, 0, 0), time(23, 0, 0, 0)); 7],
        ..DaySchedule::default()
    }
}

struct Case {
    prefs: Vec<ResolvedPref>,
    now: Timestamp,
    zone: &'static str,
    schedule: DaySchedule,
    reminders: Vec<ReminderCandidate>,
    deadlines: Vec<DeadlineCandidate>,
    triage: Vec<EntityRef>,
    sessions: Vec<RunningSession>,
    snoozes: BTreeMap<SnoozeKey, Snooze>,
    horizon_s: i64,
}

impl Case {
    /// 05:00 EST on Monday 2026-03-02, planning a day, with the wind-down
    /// off: `day()` has a sleep time, and most cases are not about it.
    fn new() -> Self {
        Self {
            prefs: vec![off("notifications.wind_down.enabled")],
            now: ts("2026-03-02T10:00Z"),
            zone: "America/New_York",
            schedule: day(),
            reminders: Vec::new(),
            deadlines: Vec::new(),
            triage: Vec::new(),
            sessions: Vec::new(),
            snoozes: BTreeMap::new(),
            horizon_s: 24 * 3600,
        }
    }

    /// The same with neither brief nor evening plan.
    fn bare() -> Self {
        let mut c = Self::new();
        c.prefs.extend([off(NO_BRIEF), off(NO_EVENING)]);
        c
    }

    fn at(mut self, now: &str) -> Self {
        self.now = ts(now);
        self
    }

    fn tz(&self) -> TimeZone {
        TimeZone::get(self.zone).unwrap()
    }

    fn horizon(&self) -> Timestamp {
        self.now + SignedDuration::from_secs(self.horizon_s)
    }

    fn candidates(&self, ledger: &mut NotificationLedger) -> Vec<(Candidate, bool)> {
        let policy = notification_policy(&self.prefs);
        let tz = self.tz();
        let due = sunrise_domain::ReminderSettings {
            quiet_hours: None,
            ..policy.reminders.clone()
        };
        let reminders = plan_reminders(
            &self.reminders,
            self.now - SignedDuration::from_hours(7 * 24),
            self.horizon(),
            &tz,
            &self.schedule,
            &due,
        );
        candidates(
            &policy,
            &Sources {
                now: self.now,
                horizon: self.horizon(),
                tz: &tz,
                clock: ClockStyle::H24,
                schedule: &self.schedule,
                reminders: &reminders,
                deadlines: &self.deadlines,
                triage: &self.triage,
                sessions: &self.sessions,
            },
            ledger,
        )
        .into_iter()
        .map(|c| snoozed(c, &self.snoozes, self.now))
        .collect()
    }

    fn plan(&self, ledger: &mut NotificationLedger) -> Vec<PlannedNotification> {
        let policy = notification_policy(&self.prefs);
        let all = self.candidates(ledger);
        let windows: Vec<FocusWindow> = self
            .sessions
            .iter()
            .map(|s| FocusWindow {
                start: s.start,
                end: extended(s, &self.snoozes),
            })
            .collect();
        let planned = place_all(
            all,
            &Placement {
                now: self.now,
                horizon: self.horizon(),
                tz: &self.tz(),
                clock: ClockStyle::H24,
                quiet: policy.reminders.quiet_hours.as_ref(),
                sessions: &windows,
            },
            ledger,
        );
        ledger.hand_over(&planned, self.now);
        planned
    }

    fn fresh(&self) -> Vec<PlannedNotification> {
        self.plan(&mut NotificationLedger::new())
    }

    fn kinds(&self) -> Vec<(NotificationKind, i64)> {
        self.fresh()
            .iter()
            .map(|n| (n.kind, n.fire_at_ms))
            .collect()
    }

    fn snooze(&mut self, kind: NotificationKind, entity: Option<EntityRef>, of: &str, to: &str) {
        self.snoozes.insert(
            SnoozeKey { kind, entity },
            Snooze {
                of: of.to_owned(),
                until_ms: ms(to),
            },
        );
    }

    fn cleared(&self, shown: &[PlannedNotification]) -> Vec<String> {
        let delivered: Vec<DeliveredNotification> = shown
            .iter()
            .map(|n| DeliveredNotification {
                identifier: n.identifier.clone(),
                occurrence: Some(n.occurrence.clone()),
            })
            .collect();
        stale(
            &self.candidates(&mut NotificationLedger::new()),
            &delivered,
            self.now,
        )
    }
}

fn candidate(kind: ReminderKind, entity: EntityRef, at: SunriseTime) -> ReminderCandidate {
    ReminderCandidate {
        entity,
        kind,
        at,
        title: "Renew passport".to_owned(),
        own_lead_s: Some(0),
        stream_lead_s: None,
        occurrence_key: None,
    }
}

fn task_at(n: u8, at: &str) -> ReminderCandidate {
    candidate(ReminderKind::Task, task(n), SunriseTime::instant(ts(at)))
}

fn deadline(n: u8, at: SunriseTime) -> DeadlineCandidate {
    DeadlineCandidate {
        task: task(n),
        title: format!("deadline {n}"),
        hard_due_at: at,
    }
}

fn session(kind: FocusKind, start: &str, end: Option<&str>) -> RunningSession {
    RunningSession {
        id: EntityRef::new(EntityKind::FocusSession, [7; 16]),
        task: task(1),
        title: "Write the report".to_owned(),
        kind,
        start: ts(start),
        end: end.map(ts),
    }
}

fn pending_of(planned: &[PlannedNotification]) -> Vec<PendingNotification> {
    planned
        .iter()
        .map(|n| PendingNotification {
            identifier: n.identifier.clone(),
            revision: Some(n.revision.clone()),
        })
        .collect()
}

// --- the daily kinds ----------------------------------------------------

/// Every planner day in the window has its own brief and evening plan: a
/// device not opened for days still gets each morning's.
#[test]
fn every_day_of_the_window_has_a_brief_and_an_evening_plan() {
    let c = Case {
        horizon_s: 3 * 24 * 3600,
        ..Case::new()
    };
    let plan = c.fresh();
    let got: Vec<_> = plan
        .iter()
        .map(|n| (n.identifier.as_str(), n.fire_at_ms))
        .collect();
    assert_eq!(
        got,
        [
            (
                "sunrise.notify.morning_brief.2026-03-02",
                ms("2026-03-02T12:15Z")
            ),
            (
                "sunrise.notify.evening_plan.2026-03-02",
                ms("2026-03-03T02:00Z")
            ),
            (
                "sunrise.notify.morning_brief.2026-03-03",
                ms("2026-03-03T12:15Z")
            ),
            (
                "sunrise.notify.evening_plan.2026-03-03",
                ms("2026-03-04T02:00Z")
            ),
            (
                "sunrise.notify.morning_brief.2026-03-04",
                ms("2026-03-04T12:15Z")
            ),
            (
                "sunrise.notify.evening_plan.2026-03-04",
                ms("2026-03-05T02:00Z")
            ),
        ],
        "07:15 and 21:00 EST"
    );
    assert_eq!(plan[0].link, "sunrise://morning");
    assert_eq!(plan[0].body, MORNING_BODY);
    assert_eq!(plan[0].actions, [NotificationAction::PlanMyDay]);
    assert!(plan.iter().all(|n| n.deferred_from_ms.is_none()));
}

#[test]
fn without_a_day_schedule_the_briefs_fire_at_eight_and_twenty() {
    let c = Case {
        schedule: DaySchedule::default(),
        ..Case::new()
    };
    assert_eq!(
        c.kinds(),
        [
            (NotificationKind::MorningBrief, ms("2026-03-02T13:00Z")),
            (NotificationKind::EveningPlan, ms("2026-03-03T01:00Z")),
        ]
    );
}

#[test]
fn offsets_move_the_briefs_and_a_toggle_silences_its_kind() {
    let mut c = Case::new();
    c.prefs.extend([
        set(
            "notifications.morning_brief.offset_s",
            PrefValue::Int(-1800),
        ),
        set("notifications.evening_plan.offset_s", PrefValue::Int(600)),
    ]);
    assert_eq!(
        c.kinds(),
        [
            (NotificationKind::MorningBrief, ms("2026-03-02T11:30Z")),
            (NotificationKind::EveningPlan, ms("2026-03-03T03:50Z")),
        ]
    );
    for (key, left) in [
        (NO_BRIEF, NotificationKind::EveningPlan),
        (NO_EVENING, NotificationKind::MorningBrief),
    ] {
        let mut c = Case::new();
        c.prefs.push(off(key));
        let kinds: Vec<_> = c.kinds().iter().map(|k| k.0).collect();
        assert_eq!(kinds, [left], "{key}");
    }
}

/// A brief on a DST day lands on its wall clock; one in the fold fires once,
/// from the earlier instant; one in the gap moves forward by the gap.
#[test]
fn a_brief_on_a_dst_day_lands_at_its_wall_clock() {
    let spring = Case::new().at("2026-03-08T06:00Z");
    assert_eq!(spring.kinds()[0].1, ms("2026-03-08T11:15Z"), "07:15 EDT");
    let autumn = Case::new().at("2026-11-01T04:00Z");
    assert_eq!(autumn.kinds()[0].1, ms("2026-11-01T12:15Z"), "07:15 EST");
    assert_eq!(autumn.kinds()[1].1, ms("2026-11-02T02:00Z"), "21:00 EST");

    let wakes = |h: i8, now: &str| {
        let c = Case {
            schedule: DaySchedule {
                weekday: [DayWindow::new(time(h, 30, 0, 0), time(23, 0, 0, 0)); 7],
                ..DaySchedule::default()
            },
            horizon_s: 48 * 3600,
            ..Case::new()
        };
        let mut briefs = c.at(now).kinds();
        briefs.retain(|(k, _)| *k == NotificationKind::MorningBrief);
        briefs[0].1
    };
    assert_eq!(wakes(1, "2026-11-01T04:00Z"), ms("2026-11-01T05:45Z"));
    assert_eq!(
        wakes(1, "2026-11-01T05:50Z"),
        ms("2026-11-02T06:45Z"),
        "tomorrow's, not the fold's second 01:45"
    );
    assert_eq!(wakes(2, "2026-03-08T05:00Z"), ms("2026-03-08T07:45Z"));
}

fn winds_down(h: i8, m: i8, now: &str) -> (String, i64) {
    let mut c = Case::bare().at(now);
    c.prefs.remove(0);
    c.zone = "America/Toronto";
    c.horizon_s = 48 * 3600;
    c.schedule.weekday = [DayWindow::new(time(7, 0, 0, 0), time(h, m, 0, 0)); 7];
    let n = c.fresh().remove(0);
    assert_eq!(n.kind, NotificationKind::WindDown);
    (n.occurrence, n.fire_at_ms)
}

/// An hour before the sleep time, by the timeline: a sleep time in the fold
/// takes its earlier instant, and one in the gap moves forward.
#[test]
fn a_wind_down_fires_its_lead_before_each_nights_sleep() {
    let is = |got: (String, i64), date: &str, at: &str| {
        assert_eq!(got, (date.to_owned(), ms(at)));
    };
    is(
        winds_down(1, 0, "2026-03-03T03:00Z"),
        "2026-03-02",
        "2026-03-03T05:00Z",
    );
    is(
        winds_down(1, 30, "2026-11-01T02:00Z"),
        "2026-10-31",
        "2026-11-01T04:30Z",
    );
    is(
        winds_down(1, 30, "2026-11-01T04:31Z"),
        "2026-11-01",
        "2026-11-02T05:30Z",
    );
    is(
        winds_down(2, 15, "2026-11-01T02:00Z"),
        "2026-10-31",
        "2026-11-01T06:15Z",
    );
    is(
        winds_down(2, 30, "2026-03-08T02:00Z"),
        "2026-03-07",
        "2026-03-08T06:30Z",
    );
    let mut none = Case::bare();
    none.prefs.remove(0);
    none.schedule = DaySchedule::default();
    assert!(none.kinds().is_empty(), "no sleep time, no wind-down");
}

/// The weekly review comes on its weekday and time, each under its date: on
/// Fridays at 16:00 until someone picks another.
#[test]
fn the_weekly_review_follows_its_cadence() {
    let mut c = Case::bare();
    c.horizon_s = 15 * 24 * 3600;
    let review = NotificationKind::WeeklyReview;
    assert_eq!(
        c.kinds(),
        [
            (review, ms("2026-03-06T21:00Z")),
            (review, ms("2026-03-13T20:00Z"))
        ]
    );
    c.prefs.push(set(
        "review.cadence",
        PrefValue::Cadence {
            day: sunrise_domain::Weekday::Su,
            at: time(17, 0, 0, 0),
        },
    ));
    let plan = c.fresh();
    let got: Vec<_> = plan
        .iter()
        .map(|n| (n.occurrence.as_str(), n.fire_at_ms))
        .collect();
    assert_eq!(
        got,
        [
            ("2026-03-08", ms("2026-03-08T21:00Z")),
            ("2026-03-15", ms("2026-03-15T21:00Z")),
        ],
        "17:00 EDT, from the day the clocks change"
    );
    assert_eq!(plan[0].link, "sunrise://review");
    c.prefs.push(off("notifications.weekly_review.enabled"));
    assert!(c.kinds().is_empty());
}

// --- tasks, blocks, routines, deadlines ---------------------------------

#[test]
fn a_reminder_carries_its_link_and_its_buttons() {
    let mut c = Case::bare();
    let block = EntityRef::new(EntityKind::Block, [2; 16]);
    let at = SunriseTime::instant(ts("2026-03-02T15:00Z"));
    let mut occurrence = candidate(ReminderKind::Block, block, at.clone());
    occurrence.occurrence_key = Some("2026-03-02T10:00".into());
    c.reminders = vec![
        task_at(1, "2026-03-02T14:00Z"),
        occurrence,
        candidate(ReminderKind::Routine, task(3), at),
    ];
    let plan = c.fresh();
    assert_eq!(plan.len(), 3);
    let of = |k| plan.iter().find(|n| n.kind == k).unwrap();

    let t = of(NotificationKind::TaskReminder);
    assert_eq!(
        t.identifier,
        format!("sunrise.notify.task_reminder.{}", task(1))
    );
    assert_eq!(t.link, format!("sunrise://task/{}", task(1)));
    assert!(t.body.is_empty());

    let b = of(NotificationKind::BlockStart);
    assert_eq!(
        b.identifier,
        format!("sunrise.notify.block_start.{block}.2026-03-02T10:00")
    );
    assert_eq!(b.link, format!("sunrise://entity/{block}"));
    assert_eq!(b.body, BLOCK_STARTING);
    assert_eq!(
        b.actions,
        [
            NotificationAction::StartFocus,
            NotificationAction::SnoozeFiveMinutes
        ]
    );
    let r = of(NotificationKind::RoutineDue);
    assert!(r.actions.contains(&NotificationAction::Skip));
    assert_eq!(r.link, format!("sunrise://task/{}", task(3)));
}

#[test]
fn a_hard_deadline_fires_its_lead_before_or_at_the_brief_of_its_date() {
    let mut c = Case::bare();
    c.deadlines = vec![
        deadline(1, SunriseTime::instant(ts("2026-03-02T22:00Z"))),
        deadline(
            2,
            SunriseTime::AllDay {
                date: civil::date(2026, 3, 2),
            },
        ),
        deadline(3, SunriseTime::instant(ts("2026-03-02T09:00Z"))),
    ];
    let plan = c.fresh();
    let got: Vec<_> = plan
        .iter()
        .map(|n| (n.entity, n.fire_at_ms, n.body.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            (Some(task(2)), ms("2026-03-02T12:15Z"), "Due today"),
            (Some(task(1)), ms("2026-03-02T21:00Z"), "Due 17:00"),
        ],
        "an hour before, and one already past is not planned"
    );
    assert_eq!(plan[1].link, format!("sunrise://task/{}", task(1)));
    c.prefs
        .push(set("notifications.deadline.lead_s", PrefValue::Uint(600)));
    assert_eq!(c.fresh()[1].fire_at_ms, ms("2026-03-02T21:50Z"));
    c.prefs.push(off("notifications.deadline.enabled"));
    assert!(c.kinds().is_empty());
}

/// A plan with no time of day has the morning a deadline that day has, set by
/// the same preference, and no lead time moves it.
#[test]
fn a_whole_day_plan_fires_when_a_deadline_that_day_does() {
    let mut c = Case::bare();
    let day = SunriseTime::all_day(civil::date(2026, 3, 2));
    c.deadlines = vec![deadline(3, day.clone())];
    c.reminders = vec![
        candidate(ReminderKind::Task, task(1), day.clone()),
        candidate(ReminderKind::Routine, task(2), day),
    ];
    c.reminders[0].own_lead_s = Some(3600);
    let at = |c: &Case| -> Vec<i64> { c.kinds().into_iter().map(|(_, at)| at).collect() };
    assert_eq!(at(&c), [ms("2026-03-02T12:15Z"); 3]);
    c.prefs.push(set(
        "notifications.morning_brief.offset_s",
        PrefValue::Int(1800),
    ));
    assert_eq!(at(&c), [ms("2026-03-02T12:30Z"); 3]);
}

/// The window is closed at both ends.
#[test]
fn the_window_holds_its_ends_and_nothing_past_them() {
    let mut c = Case::bare();
    c.horizon_s = 3600;
    c.prefs
        .push(set("notifications.deadline.lead_s", PrefValue::Uint(0)));
    c.deadlines = [
        "2026-03-02T10:00Z",
        "2026-03-02T11:00Z",
        "2026-03-02T11:00:01Z",
    ]
    .iter()
    .zip(1u8..)
    .map(|(at, n)| deadline(n, SunriseTime::instant(ts(at))))
    .collect();
    let planned: Vec<_> = c.fresh().iter().filter_map(|n| n.entity).collect();
    assert_eq!(planned, [task(1), task(2)]);
}

// --- the triage nudge ---------------------------------------------------

/// With the brief on, the queue is folded into the next one only: what it
/// will hold later is not known today.
#[test]
fn the_triage_queue_is_named_by_the_next_brief_alone() {
    let mut c = Case::new();
    c.triage = vec![task(1), task(2), task(3)];
    c.horizon_s = 48 * 3600;
    let mut briefs = c.fresh();
    assert!(briefs
        .iter()
        .all(|n| n.kind != NotificationKind::TriageNudge));
    briefs.retain(|n| n.kind == NotificationKind::MorningBrief);
    assert_eq!(briefs[0].body, "3 tasks need a decision");
    assert_eq!(briefs[0].count, Some(3));
    assert!(briefs[0].actions.contains(&NotificationAction::OpenTriage));
    assert_eq!(
        (briefs[1].body.as_str(), briefs[1].count),
        (MORNING_BODY, None)
    );
}

/// With the brief off the nudge fires alone, once a day, and only for a queue
/// that changed.
#[test]
fn the_triage_nudge_fires_once_for_a_changed_queue() {
    let mut c = Case::bare();
    c.triage = vec![task(1), task(2), task(3)];
    let mut ledger = NotificationLedger::new();
    let nudge = c.plan(&mut ledger);
    assert_eq!(nudge.len(), 1);
    assert_eq!(nudge[0].kind, NotificationKind::TriageNudge);
    assert_eq!(nudge[0].fire_at_ms, ms("2026-03-02T12:15Z"));
    assert_eq!(nudge[0].link, "sunrise://triage");
    assert_eq!(nudge[0].level, InterruptionLevel::Passive);
    assert_eq!(c.plan(&mut ledger.clone()), nudge, "the same request");

    // It fired. An untouched queue does not nag tomorrow; a changed one does.
    c.now = ts("2026-03-02T13:00Z");
    assert!(c.plan(&mut ledger).is_empty());
    assert_eq!(
        ledger.nudged.as_ref().map(|n| n.date),
        Some(civil::date(2026, 3, 2))
    );
    let shown = [DeliveredNotification {
        identifier: nudge[0].identifier.clone(),
        occurrence: Some(nudge[0].occurrence.clone()),
    }];
    let standing = c.candidates(&mut ledger.clone());
    assert!(stale(&standing, &shown, c.now).is_empty(), "still waiting");

    c.triage.push(task(4));
    let changed = c.plan(&mut ledger);
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].fire_at_ms, ms("2026-03-03T12:15Z"));
    assert_eq!(changed[0].body, "4 tasks need a decision");

    // An empty queue nudges nothing, forgets the one planned so it never
    // counts as fired, and takes the one on screen away.
    c.triage.clear();
    let empty = c.candidates(&mut ledger);
    assert_eq!(stale(&empty, &shown, c.now), [shown[0].identifier.clone()]);
    assert_eq!(ledger.nudge_planned, None);
    c.triage.push(task(9));
    c.prefs.push(off("notifications.triage_nudge.enabled"));
    assert!(c.fresh().is_empty());
}

#[test]
fn a_queues_fingerprint_reads_its_ids_in_any_order() {
    assert_eq!(
        triage_fingerprint(&[task(1), task(2)]),
        triage_fingerprint(&[task(2), task(1)])
    );
    assert_ne!(
        triage_fingerprint(&[task(1)]),
        triage_fingerprint(&[task(1), task(2)])
    );
    // FNV-1a over the bytes and a terminating zero, the same on every build.
    assert_eq!(fnv(FNV_BASIS, "a"), 0x089b_e207_b544_f1e4);
}

#[test]
fn the_clock_style_follows_the_time_format_preference() {
    for (format, locale_24h, style) in [
        (Some("h12"), true, ClockStyle::H12),
        (Some("h24"), false, ClockStyle::H24),
        (Some("locale"), true, ClockStyle::H24),
        (None, false, ClockStyle::H12),
    ] {
        assert_eq!(ClockStyle::from_time_format(format, locale_24h), style);
    }
    let at = ts("2026-03-02T11:30Z");
    assert_eq!(ClockStyle::H12.format(at, &TimeZone::UTC), "11:30 AM");
}
