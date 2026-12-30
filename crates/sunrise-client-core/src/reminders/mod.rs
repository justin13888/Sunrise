//! Turning the vault into the notifications this device should be holding,
//! and keeping the OS's schedule equal to it
//! (`docs/08-features/notifications.md`).
//!
//! One call, [`schedule()`], answers for every kind of the catalog: what the
//! OS should hold, what to change for it to, what to post now, and which
//! notifications already on screen no longer stand. A client hands the
//! answer to the OS and decides nothing.
//!
//! The path of a scheduled notification is `sources` (what there is to
//! notify about, and when it is due), `plan` (its snooze, the focus sessions
//! and quiet hours, then the earliest kept), [`reconcile`] (against what the
//! OS holds). The on-event kinds are `alerts`. [`press()`] is the way back: a
//! button, checked against the same sources, so one on a notification that no
//! longer stands does nothing.
//!
//! # Identity is what it is about, never the fire time
//!
//! [`identifier`] names the kind, and the entity, the occurrence of a
//! recurring block, or the day (`docs/11-adr/0066-times-survive-travel.md`
//! §5). A reminder that moves — a task rescheduled, or a floating 09:00
//! re-planned in a new zone — keeps its identifier and gets a new
//! [`PlannedNotification::revision`], and [`reconcile`] answers "replace"
//! rather than "add one, cancel one".
//!
//! Which *firing* of it a notification is, is its
//! [`PlannedNotification::occurrence`]. It changes when the time in the vault
//! does, or when the notification is snoozed, and not with the device or its
//! zone: that is what makes one on screen here stale after a change made
//! elsewhere.
//!
//! # A sync burst re-arms nothing
//!
//! A client follows the change feed and re-plans on every batch, so a sync
//! catch-up runs [`reconcile`] dozens of times in a row. An unchanged plan
//! answers with only [`Changes::kept`], and a client that acts on the rest
//! touches the OS not at all.
//!
//! Everything here is pure except [`schedule()`], [`press()`] and
//! [`read_policy`], which read the vault.

mod alerts;
mod ledger;
mod plan;
mod policy;
mod press;
mod schedule;
mod sources;

pub use alerts::{
    alert_identifier, raise_alerts, security_identifier, stall, AlertInputs, Stall, SyncHealth,
    SYNC_STALL_AFTER_MS,
};
pub use ledger::{HeldForFocus, NotificationLedger, NudgeRecord, LEDGER_VERSION};
pub use policy::{notification_policy, NotificationPolicy};
pub use press::{press, Press, PressOutcome};
pub use schedule::{read_policy, schedule, Schedule, ScheduleRequest};
pub use sources::{
    triage_fingerprint, RunningSession, BLOCK_STARTING, BREAK_OVER, EVENING_BODY, EVENING_TITLE,
    FOCUS_OVER, MORNING_BODY, MORNING_TITLE, REVIEW_BODY, REVIEW_TITLE, TRIAGE_TITLE,
    WIND_DOWN_TITLE,
};

use std::collections::{BTreeMap, BTreeSet};

use jiff::tz::TimeZone;
use jiff::Timestamp;
use sunrise_domain::{InterruptionLevel, NotificationAction, NotificationKind};
use sunrise_id::EntityRef;

/// Every identifier the app hands the OS starts with it.
pub const PREFIX: &str = "sunrise.";

/// Every scheduled notification's identifier starts with it.
pub const SCHEDULED_PREFIX: &str = "sunrise.notify.";

/// Every posted alert's identifier starts with it. No reconcile cancels one.
pub const ALERT_PREFIX: &str = "sunrise.alert.";

/// The most notifications to leave pending: Apple's limit. It keeps the 64
/// soonest and silently discards the rest, so the cap is applied here, where
/// the same 64 are chosen on purpose.
pub const MAX_SCHEDULED: usize = 64;

/// What the body says when quiet hours moved a reminder.
pub const QUIET_HOURS_NOTE: &str = "Held for quiet hours";

/// What the body says when a focus session held a reminder.
pub const FOCUS_NOTE: &str = "Held for focus";

/// How a wall-clock time is written on a notification.
///
/// The caller decides, from the `time_format` preference and, for `"locale"`,
/// the platform's locale, so nothing here reads a locale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockStyle {
    /// `6:30 AM`.
    H12,
    /// `06:30`.
    H24,
}

impl ClockStyle {
    /// The style for a `time_format` preference value (`"h12"`, `"h24"` or
    /// `"locale"`), with `locale_uses_24h` answering `"locale"`.
    #[must_use]
    pub fn from_time_format(time_format: Option<&str>, locale_uses_24h: bool) -> Self {
        match time_format {
            Some("h12") => Self::H12,
            Some("h24") => Self::H24,
            _ if locale_uses_24h => Self::H24,
            _ => Self::H12,
        }
    }

    /// `at`, as a wall clock in `tz`.
    #[must_use]
    pub fn format(self, at: Timestamp, tz: &TimeZone) -> String {
        let zoned = at.to_zoned(tz.clone());
        match self {
            Self::H12 => zoned.strftime("%-I:%M %p").to_string(),
            Self::H24 => zoned.strftime("%H:%M").to_string(),
        }
    }
}

/// What happened to the account identity (ADR-0089), as the parts of a sentence. The
/// catalog has the sentences, under `common.identity_notice`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityNotice {
    /// `by` replaced it.
    Replaced {
        /// The device's name, where it is known.
        by: Option<String>,
    },
    /// There are several replacements to choose from. One this device does not follow was
    /// made by `by`, or by this device where that is `None`.
    Contested {
        /// The device's name, where it is known.
        by: Option<String>,
        /// Whether this device made the one it does not follow.
        this_device: bool,
        /// What its list removed, by who did it. That does not count on this device.
        removed: Vec<sunrise_core::alerts::RemovedBy>,
        /// How `by` was removed itself, where it was.
        removal: Option<sunrise_core::alerts::Removal>,
    },
    /// `by` was removed and replaced it, and this device did not take that.
    Refused {
        /// The device's name, where it is known.
        by: Option<String>,
        /// The other device that removed it, where that is known.
        removed_by: Option<String>,
        /// Whether the person removed it on this device.
        removed_here: bool,
        /// Whether `removed_by` was removed as well.
        remover_removed: bool,
    },
    /// This device follows what `by` made, and `by` was removed since the person chose it.
    Doubted {
        /// The device's name, where it is known.
        by: Option<String>,
        /// The other device that removed it, where that is known.
        removed_by: Option<String>,
        /// Whether `removed_by` was removed as well.
        remover_removed: bool,
    },
    /// `device` was removed and may hold its secret still.
    RemovalUnfinished {
        /// The device's name, where it is known.
        device: Option<String>,
    },
}

/// One local notification the OS should be holding, or show now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedNotification {
    /// Stable across re-plans; see [`identifier`].
    pub identifier: String,
    /// Changes whenever anything the OS shows, fires on or hands back
    /// changes. A client stores it with the request and hands it back in
    /// [`PendingNotification::revision`].
    pub revision: String,
    /// Which kind of the catalog.
    pub kind: NotificationKind,
    /// Which firing of it, see the module docs. A client stores it with the
    /// request too, and hands it back in [`DeliveredNotification`] and
    /// [`Press`].
    pub occurrence: String,
    /// The title, in English unless it is the entity's.
    pub title: String,
    /// The line under it, in English; empty when the title says everything.
    pub body: String,
    /// What a client writes the title and the line from, in the reader's language. Both
    /// are empty then.
    pub notice: Option<IdentityNotice>,
    /// The entity it is about: the task, the block, the session, the device.
    /// `None` for one about a day.
    pub entity: Option<EntityRef>,
    /// A name it carries: a device's nickname, a zone.
    pub subject: Option<String>,
    /// A number it carries: the triage queue's length.
    pub count: Option<u32>,
    /// What a tap opens, as a `sunrise://` link.
    pub link: String,
    /// Its buttons, in order.
    pub actions: Vec<NotificationAction>,
    /// How loud it is.
    pub level: InterruptionLevel,
    /// The absolute instant to fire at, epoch milliseconds, after lead time,
    /// snooze, focus and quiet hours. An OS trigger built from it must stay at
    /// this instant when the device's zone changes (#520); a floating reminder
    /// follows the zone by being re-planned.
    pub fire_at_ms: i64,
    /// When focus or quiet hours moved it, the instant it was due, epoch ms.
    pub deferred_from_ms: Option<i64>,
}

impl PlannedNotification {
    /// `c`, saying `body`, at `at`.
    fn of(c: sources::Candidate, body: &str, at: Timestamp) -> Self {
        let fire_at_ms = at.as_millisecond();
        let actions: Vec<String> = c.actions.iter().map(|a| format!("{a:?}")).collect();
        // The names in it, since the client writes them into the text.
        let notice = c.notice.as_ref().map(|n| format!("{n:?}"));
        let hash = [c.kind.tag(), &c.occurrence, &c.title, body, &c.link]
            .into_iter()
            .chain(actions.iter().chain(&notice).map(String::as_str))
            .fold(FNV_BASIS, fnv);
        Self {
            revision: format!("{fire_at_ms}.{hash:016x}"),
            identifier: c.identifier,
            kind: c.kind,
            occurrence: c.occurrence,
            title: c.title,
            body: body.to_owned(),
            notice: c.notice,
            entity: c.entity,
            subject: c.subject,
            count: c.count,
            link: c.link,
            actions: c.actions,
            level: c.kind.level(),
            fire_at_ms,
            deferred_from_ms: (at != c.due).then(|| c.due.as_millisecond()),
        }
    }
}

const FNV_BASIS: u64 = 0xcbf2_9ce4_8422_2325;

/// FNV-1a over `part` and a terminating zero, so the same on every build.
fn fnv(mut hash: u64, part: &str) -> u64 {
    for byte in part.bytes().chain(std::iter::once(0)) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// A request the OS is holding, as the client read it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingNotification {
    /// The request's identifier.
    pub identifier: String,
    /// The [`PlannedNotification::revision`] it was scheduled with. `None`
    /// for a request that carries none, which is always replaced.
    pub revision: Option<String>,
}

/// A notification still on screen, as the client read it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveredNotification {
    /// Its identifier.
    pub identifier: String,
    /// The [`PlannedNotification::occurrence`] it was scheduled with. `None`
    /// for one that carries none, which never stands.
    pub occurrence: Option<String>,
}

/// The difference between what the OS holds and what it should hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changes {
    /// Not held yet: schedule each.
    pub add: Vec<PlannedNotification>,
    /// Held under the same identifier with another revision: schedule each
    /// again, which replaces the held request.
    pub replace: Vec<PlannedNotification>,
    /// Ours, held, and no longer wanted: withdraw each.
    pub cancel: Vec<String>,
    /// Held and still correct: leave alone.
    pub kept: Vec<String>,
    /// On screen and no longer true: remove each. Its task was done, moved or
    /// snoozed, here or on another device.
    pub clear: Vec<String>,
}

impl Changes {
    /// Whether there is nothing to do.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.add.is_empty()
            && self.replace.is_empty()
            && self.cancel.is_empty()
            && self.clear.is_empty()
    }
}

/// The identifier of the scheduled notification of `kind` about `entity`,
/// and `which` of its occurrences: a recurring block's key, a day's date.
#[must_use]
pub fn identifier(
    kind: NotificationKind,
    entity: Option<EntityRef>,
    which: Option<&str>,
) -> String {
    let mut out = format!("{SCHEDULED_PREFIX}{}", kind.tag());
    if let Some(entity) = entity {
        out.push('.');
        out.push_str(&entity.to_string());
    }
    if let Some(which) = which {
        out.push('.');
        out.push_str(which);
    }
    out
}

/// Whether [`reconcile`] manages `identifier`: everything this app hands the
/// OS but the alerts. What an older build scheduled is included, so an update
/// leaves none of it behind.
#[must_use]
pub fn is_reconciled(identifier: &str) -> bool {
    identifier.starts_with(PREFIX) && !identifier.starts_with(ALERT_PREFIX)
}

/// Desired against pending: what to add, replace, cancel and leave.
#[must_use]
pub fn reconcile(desired: &[PlannedNotification], pending: &[PendingNotification]) -> Changes {
    let ours: BTreeMap<&str, Option<&str>> = pending
        .iter()
        .filter(|p| is_reconciled(&p.identifier))
        .map(|p| (p.identifier.as_str(), p.revision.as_deref()))
        .collect();
    let mut out = Changes::default();
    let mut wanted = BTreeSet::new();
    for d in desired {
        wanted.insert(d.identifier.as_str());
        match ours.get(d.identifier.as_str()) {
            None => out.add.push(d.clone()),
            Some(Some(rev)) if *rev == d.revision => out.kept.push(d.identifier.clone()),
            Some(_) => out.replace.push(d.clone()),
        }
    }
    out.cancel = ours
        .keys()
        .filter(|id| !wanted.contains(*id))
        .map(|id| (*id).to_owned())
        .collect();
    out.kept.sort();
    out
}

#[cfg(test)]
mod tests;
