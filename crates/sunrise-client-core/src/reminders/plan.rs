//! From what there is to notify about to what the OS should hold: each
//! candidate placed once, through its snooze, the focus sessions and quiet
//! hours, then the earliest kept.
//!
//! # A held notification is never lost
//!
//! A notification due during a focus session waits for its end, and one due
//! in quiet hours for theirs. Both are still to fire after they are due, so a
//! re-plan in between keeps every notification whose *placed* instant is
//! ahead, whatever its due one. A session with no planned end holds nothing
//! past its cap ([`FocusWindow::release`]), so what it holds is with the OS
//! too, and rings if the device sleeps through its end. A session that ends
//! early releases what it held 30 s later; [`NotificationLedger`] remembers
//! what that is and what has rung here, because nothing else tells a held
//! reminder from one that has already rung.

use std::collections::{BTreeMap, BTreeSet};

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use sunrise_domain::{
    apply_quiet_hours, focus_hold, FocusWindow, NotificationKind, QuietHours, QuietHoursPolicy,
    Snooze, SnoozeKey, SnoozeSpan, SunriseTime, FOCUS_RELEASE_S, QUIET_HOURS_QUEUE_CAP_S,
};

use super::ledger::{HeldForFocus, NotificationLedger};
use super::sources::{is_dated, Candidate, RunningSession};
use super::{ClockStyle, DeliveredNotification, PlannedNotification, FOCUS_NOTE, QUIET_HOURS_NOTE};
use crate::schedule::snoozed_to;

/// What moves a candidate.
#[derive(Debug, Clone, Copy)]
pub(super) struct Placement<'a> {
    pub(super) now: Timestamp,
    pub(super) horizon: Timestamp,
    pub(super) tz: &'a TimeZone,
    pub(super) clock: ClockStyle,
    pub(super) quiet: Option<&'a QuietHours>,
    pub(super) sessions: &'a [FocusWindow],
}

/// Where the session `s` is planned to end, a `+5 min` pressed on any device
/// included.
pub(super) fn extended(
    s: &RunningSession,
    snoozes: &BTreeMap<SnoozeKey, Snooze>,
) -> Option<Timestamp> {
    let end = s.end?;
    let key = SnoozeKey {
        kind: NotificationKind::FocusEnd,
        entity: Some(s.id),
    };
    let moved = snoozes
        .get(&key)
        .filter(|z| z.of == end.as_millisecond().to_string())
        .and_then(|z| Timestamp::from_millisecond(z.until_ms).ok());
    Some(moved.unwrap_or(end))
}

/// The occurrence of a snoozed candidate: another one, so the notification it
/// was snoozed from is stale wherever it is still on screen.
fn moved(of: &str, until_ms: i64) -> String {
    format!("{of}@{until_ms}")
}

/// `c` as the vault's snoozes leave it, and whether one of them moved it.
pub(super) fn snoozed(
    mut c: Candidate,
    snoozes: &BTreeMap<SnoozeKey, Snooze>,
) -> (Candidate, bool) {
    let entity = c.entity.filter(|_| !is_dated(c.kind));
    let key = SnoozeKey {
        kind: c.kind,
        entity,
    };
    let Some(z) = snoozes.get(&key).filter(|z| z.of == c.occurrence) else {
        return (c, false);
    };
    let Ok(until) = Timestamp::from_millisecond(z.until_ms) else {
        return (c, false);
    };
    c.due = until;
    c.occurrence = moved(&c.occurrence, z.until_ms);
    (c, true)
}

/// Whether a task planned at `plan` is on the date after `now`'s or a later
/// one already, so that "Snooze until tomorrow" has nowhere to put it.
///
/// A reminder rings before its task by the lead time: a day before one with a
/// lead of a day, or before midnight for one just after. Moving such a plan to
/// tomorrow leaves it where it is, or brings it forward, and either way
/// nothing rings again.
pub(super) fn past_a_day(plan: &SunriseTime, now: Timestamp, tz: &TimeZone) -> bool {
    snoozed_to(Some(plan), SnoozeSpan::Tomorrow, now, tz)
        .ok()
        .and_then(|to| to.resolve_in(tz))
        .zip(plan.resolve_in(tz))
        .is_some_and(|(to, planned)| to <= planned)
}

/// Why a notification fires later than it is due.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Held {
    No,
    ForFocus,
    ForQuietHours,
}

/// Where the focus sessions leave `c`, and what the ledger remembers of it.
fn through_focus(
    c: &Candidate,
    p: &Placement<'_>,
    before: &BTreeMap<String, HeldForFocus>,
    rung: &BTreeSet<String>,
    after: &mut BTreeMap<String, HeldForFocus>,
) -> Option<Timestamp> {
    if c.kind.passes_focus() {
        return Some(c.due);
    }
    // A session that reached this device late cannot hold what rang before.
    if rung.contains(&c.identifier) {
        return None;
    }
    let rule = p.quiet.map_or(QuietHoursPolicy::Queue, |q| q.policy);
    let mut remember = |fires_at: Option<Timestamp>, released: bool| {
        after.insert(
            c.identifier.clone(),
            HeldForFocus {
                occurrence: c.occurrence.clone(),
                fires_at_ms: fires_at.map(Timestamp::as_millisecond),
                released,
            },
        );
    };
    let at = focus_hold(c.due, c.kind, p.sessions, rule);
    if at != Some(c.due) {
        if rule == QuietHoursPolicy::Queue {
            remember(at, false);
        }
        return at;
    }
    let held = before
        .get(&c.identifier)
        .filter(|h| h.occurrence == c.occurrence && c.due <= p.now);
    let Some(held) = held else {
        return Some(c.due);
    };
    let fires_at = held
        .fires_at_ms
        .and_then(|ms| Timestamp::from_millisecond(ms).ok());
    match fires_at {
        // It rang then, unless quiet hours hold it still.
        Some(at) if at <= p.now => {
            let hold = SignedDuration::from_secs(QUIET_HOURS_QUEUE_CAP_S);
            if p.now.duration_since(at) > hold {
                return Some(c.due);
            }
            remember(Some(at), held.released);
            Some(at)
        }
        Some(at) if held.released => {
            remember(Some(at), true);
            Some(at)
        }
        _ => {
            let at = p.now + SignedDuration::from_secs(FOCUS_RELEASE_S);
            if at.as_second() - c.due.as_second() > QUIET_HOURS_QUEUE_CAP_S {
                return None;
            }
            remember(Some(at), true);
            Some(at)
        }
    }
}

/// What the OS should hold, earliest first, of `candidates`: each placed,
/// inside the window, one per identifier.
pub(super) fn place_all(
    candidates: Vec<(Candidate, bool)>,
    p: &Placement<'_>,
    ledger: &mut NotificationLedger,
) -> Vec<PlannedNotification> {
    let before = std::mem::take(&mut ledger.held);
    let rung = ledger.rung(&candidates, p.now);
    let mut after = BTreeMap::new();
    let mut out: Vec<PlannedNotification> = candidates
        .into_iter()
        .filter(|(c, _)| c.due <= p.horizon)
        .filter_map(|(c, is_snoozed)| {
            let focus = through_focus(&c, p, &before, &rung, &mut after)?;
            // A snooze is a time the user picked, like a sleep time inside
            // the quiet window.
            let at = if is_snoozed || !c.kind.held_by_quiet_hours() {
                focus
            } else {
                apply_quiet_hours(&focus.to_zoned(p.tz.clone()), p.quiet)?
            };
            let held = match (focus == c.due, at == focus) {
                (true, true) => Held::No,
                (false, _) => Held::ForFocus,
                (true, false) => Held::ForQuietHours,
            };
            if at < p.now {
                return None;
            }
            Some(finish(c, at, held, p))
        })
        .collect();
    ledger.held = after;
    out.sort_by(|a, b| {
        a.fire_at_ms
            .cmp(&b.fire_at_ms)
            .then_with(|| a.identifier.cmp(&b.identifier))
    });
    let mut seen = BTreeSet::new();
    out.retain(|n| seen.insert(n.identifier.clone()));
    let nudge = out.iter().find(|n| n.kind == NotificationKind::TriageNudge);
    if let Some(planned) = &mut ledger.nudge_planned {
        match nudge {
            Some(n) => planned.fire_at_ms = n.fire_at_ms,
            None => ledger.nudge_planned = None,
        }
    }
    out
}

fn finish(mut c: Candidate, at: Timestamp, held: Held, p: &Placement<'_>) -> PlannedNotification {
    // Not offered where it would do nothing, as of when it rings: that is
    // when somebody reads the buttons.
    if c.plan
        .as_ref()
        .is_some_and(|plan| past_a_day(plan, at, p.tz))
    {
        c.actions = c.kind.other_actions().to_vec();
    }
    let note = match held {
        Held::No => None,
        Held::ForFocus => Some(FOCUS_NOTE),
        Held::ForQuietHours => Some(QUIET_HOURS_NOTE),
    };
    let mut parts: Vec<String> = [c.body.clone()]
        .into_iter()
        .filter(|b| !b.is_empty())
        .collect();
    if let Some(note) = note {
        parts.push(format!("{note} · due {}", p.clock.format(c.due, p.tz)));
    }
    PlannedNotification::of(c, &parts.join(" · "), at)
}

/// The identifiers in `delivered` that no longer stand: the task is done,
/// moved or gone, the notification was snoozed on some device, the session
/// has ended, or a newer brief is on screen.
pub(super) fn stale(
    candidates: &[(Candidate, bool)],
    delivered: &[DeliveredNotification],
    now: Timestamp,
) -> Vec<String> {
    let mut newest: BTreeMap<NotificationKind, (Timestamp, &str)> = BTreeMap::new();
    for (c, _) in candidates {
        if is_dated(c.kind) && c.due <= now {
            let e = newest.entry(c.kind).or_insert((c.due, &c.identifier));
            if c.due > e.0 {
                *e = (c.due, &c.identifier);
            }
        }
    }
    let stands = |d: &DeliveredNotification| {
        candidates.iter().any(|(c, _)| {
            c.identifier == d.identifier
                && Some(c.occurrence.as_str()) == d.occurrence.as_deref()
                && newest
                    .get(&c.kind)
                    .is_none_or(|(due, id)| *id == c.identifier || c.due > *due)
        })
    };
    delivered
        .iter()
        .filter(|d| super::is_reconciled(&d.identifier) && !stands(d))
        .map(|d| d.identifier.clone())
        .collect()
}
