//! The on-event kinds: security events, sync stalled, time zone changed,
//! shared change (`docs/08-features/notifications.md` #10, #12–#15, #17).
//!
//! Each is posted once and never reconciled: its identifier is under
//! [`super::ALERT_PREFIX`], which no reconcile cancels, and the
//! [`NotificationLedger`] remembers it was posted. A security event passes
//! focus, quiet hours and this device's own switch: it is always on. The
//! others follow all three.

use jiff::tz::TimeZone;
use jiff::Timestamp;
use std::collections::BTreeMap;
use sunrise_core::{SecurityEvent, SecurityEventKind, SharedChange};
use sunrise_domain::{place, FocusWindow, NotificationKind};
use sunrise_id::{EntityKind, EntityRef};
use sunrise_sync::SyncState;

use super::ledger::NotificationLedger;
use super::policy::NotificationPolicy;
use super::sources::Candidate;
use super::{IdentityNotice, PlannedNotification, ALERT_PREFIX};

/// How long local ops may wait unacknowledged, with the network up, before
/// sync reads as stalled: 6 hours (#12).
pub const SYNC_STALL_AFTER_MS: u64 = 6 * 60 * 60 * 1000;

/// What the stall rule reads about sync on this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncHealth {
    /// The session's state.
    pub state: SyncState,
    /// [`sunrise_core::Core::oldest_unacked_ms`].
    pub oldest_unacked_ms: Option<u64>,
    /// Whether the device has a network, as the OS says.
    pub network_available: bool,
}

/// Why sync reads as stalled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stall {
    /// The relay ended the session and will not take this device back on
    /// its own ([`SyncState::Stopped`]).
    Refused,
    /// Ops waited [`SYNC_STALL_AFTER_MS`] for the relay with the network up.
    Unacknowledged,
}

/// Whether `health` is a stall at `now_ms`, and which.
#[must_use]
pub fn stall(health: &SyncHealth, now_ms: u64) -> Option<Stall> {
    if health.state == SyncState::Stopped {
        return Some(Stall::Refused);
    }
    let waited = health
        .oldest_unacked_ms
        .is_some_and(|t| now_ms.saturating_sub(t) >= SYNC_STALL_AFTER_MS);
    (health.network_available && waited).then_some(Stall::Unacknowledged)
}

/// What an alert pass reads.
#[derive(Debug, Clone, Copy)]
pub struct AlertInputs<'a> {
    /// "Now".
    pub now: Timestamp,
    /// The reader's zone.
    pub tz: &'a TimeZone,
    /// Its IANA name, `None` while it is a stand-in.
    pub zone: Option<&'a str>,
    /// [`sunrise_core::Core::security_events`].
    pub events: &'a [SecurityEvent],
    /// Sync on this device.
    pub sync: Option<SyncHealth>,
    /// [`sunrise_core::Core::shared_changes`] since the ledger's
    /// `shared_seen_ms`.
    pub shared: &'a [SharedChange],
    /// The focus sessions running.
    pub sessions: &'a [FocusWindow],
}

/// The identifier a security event is posted under.
#[must_use]
pub fn security_identifier(event: &SecurityEvent) -> String {
    let (kind, subject) = match event.kind {
        SecurityEventKind::DeviceJoined => (
            NotificationKind::DevicePaired,
            EntityRef::new(EntityKind::Device, event.subject).to_string(),
        ),
        SecurityEventKind::DeviceRevoked => (
            NotificationKind::DeviceRevoked,
            EntityRef::new(EntityKind::Device, event.subject).to_string(),
        ),
        SecurityEventKind::RecoveryCodeRetired => (
            NotificationKind::RecoveryCode,
            crate::ids::hex_id(&event.subject),
        ),
        SecurityEventKind::IdentityReplaced => (
            NotificationKind::RecoveryCode,
            format!("{}.replaced", crate::ids::hex_id(&event.subject)),
        ),
        SecurityEventKind::IdentityContested => (
            NotificationKind::RecoveryCode,
            // A removal that this device learns of later is told once more, and again
            // after each answer.
            format!(
                "{}.contested{}",
                crate::ids::hex_id(&event.subject),
                match (event.removed.is_empty(), event.removals_answered) {
                    (true, _) => String::new(),
                    (false, 0) => ".removals".to_owned(),
                    (false, answered) => format!(".removals.{answered}"),
                }
            ),
        ),
        SecurityEventKind::IdentityRefused => (
            NotificationKind::RecoveryCode,
            format!("{}.refused", crate::ids::hex_id(&event.subject)),
        ),
        SecurityEventKind::IdentityDoubted => (
            NotificationKind::RecoveryCode,
            format!("{}.doubted", crate::ids::hex_id(&event.subject)),
        ),
        SecurityEventKind::RemovalUnfinished => (
            NotificationKind::RecoveryCode,
            format!("{}.unfinished", crate::ids::hex_id(&event.subject)),
        ),
    };
    format!("{ALERT_PREFIX}{}.{subject}", kind.tag())
}

/// The fixed identifier of a kind with one alert at a time.
#[must_use]
pub fn alert_identifier(kind: NotificationKind) -> String {
    format!("{ALERT_PREFIX}{}", kind.tag())
}

/// What a person does where a device they had removed did it. This device then follows
/// the removed one, and only pairing it again brings it back (ADR-0089).
fn again_if_removed(by: &str) -> String {
    format!("If you had removed {by}, remove this device too and pair it again.")
}

/// The parts of what a client says of the account identity.
fn identity_notice(event: &SecurityEvent) -> Option<IdentityNotice> {
    let by = event.by.clone();
    match event.kind {
        SecurityEventKind::IdentityReplaced => Some(IdentityNotice::Replaced { by }),
        SecurityEventKind::IdentityContested => Some(IdentityNotice::Contested {
            by,
            this_device: event.this_device,
            removed: event.removed.clone(),
            removal: event.removal.clone(),
        }),
        SecurityEventKind::IdentityRefused => {
            let how = event.removal.clone().unwrap_or_default();
            Some(IdentityNotice::Refused {
                by,
                removed_by: how.by,
                removed_here: how.here,
                remover_removed: how.remover_removed,
            })
        }
        SecurityEventKind::IdentityDoubted => {
            let how = event.removal.clone().unwrap_or_default();
            Some(IdentityNotice::Doubted {
                by,
                removed_by: how.by,
                remover_removed: how.remover_removed,
            })
        }
        SecurityEventKind::RemovalUnfinished => Some(IdentityNotice::RemovalUnfinished {
            device: event.nickname.clone(),
        }),
        SecurityEventKind::DeviceJoined
        | SecurityEventKind::DeviceRevoked
        | SecurityEventKind::RecoveryCodeRetired => None,
    }
}

fn security_alert(event: &SecurityEvent, now: Timestamp) -> Candidate {
    let a_device = || "A device".to_owned();
    let name = event.nickname.clone().unwrap_or_else(a_device);
    let by = event.by.clone().unwrap_or_else(|| "a device".to_owned());
    let again = again_if_removed(&by);
    let (kind, title, body) = match event.kind {
        SecurityEventKind::DeviceJoined => (
            NotificationKind::DevicePaired,
            "New device on your account",
            format!("{name} joined. If this was not you, revoke it."),
        ),
        SecurityEventKind::DeviceRevoked if event.this_device => (
            NotificationKind::DeviceRevoked,
            "Device removed",
            "This device was removed from your account. Reminders have stopped here.".to_owned(),
        ),
        SecurityEventKind::DeviceRevoked if event.by.is_some() => (
            NotificationKind::DeviceRevoked,
            "Device removed",
            format!("{name} was removed from your account by {by}. {again}"),
        ),
        SecurityEventKind::DeviceRevoked => (
            NotificationKind::DeviceRevoked,
            "Device removed",
            format!("{name} was removed from your account."),
        ),
        SecurityEventKind::RecoveryCodeRetired if event.this_device => (
            NotificationKind::RecoveryCode,
            "Recovery code changed",
            "Your old recovery code no longer works.".to_owned(),
        ),
        SecurityEventKind::RecoveryCodeRetired => (
            NotificationKind::RecoveryCode,
            "Recovery code changed",
            format!("Your old recovery code no longer works, because of {by}. {again}"),
        ),
        // [`identity_notice`] has these.
        SecurityEventKind::IdentityReplaced
        | SecurityEventKind::IdentityContested
        | SecurityEventKind::IdentityRefused
        | SecurityEventKind::IdentityDoubted
        | SecurityEventKind::RemovalUnfinished => {
            (NotificationKind::RecoveryCode, "", String::new())
        }
    };
    let mut alert = alert(security_identifier(event), kind, now).saying(title, body);
    alert.notice = identity_notice(event);
    if event.kind == SecurityEventKind::RecoveryCodeRetired {
        return alert.linked("sunrise://settings/security");
    }
    if kind == NotificationKind::RecoveryCode {
        return alert.linked("sunrise://devices");
    }
    let mut alert = alert
        .about(EntityRef::new(EntityKind::Device, event.subject))
        .linked("sunrise://devices");
    alert.subject.clone_from(&event.nickname);
    alert
}

/// An alert raised at `now`. Its occurrence is that instant: it is posted
/// once, so nothing looks it up again.
fn alert(identifier: String, kind: NotificationKind, now: Timestamp) -> Candidate {
    Candidate::new(identifier, kind, now.as_millisecond().to_string(), now)
}

/// One alert per shared stream that changed, whatever number of its tasks
/// did: the stream's name, over the one task or how many.
fn shared_alerts(changes: &[SharedChange], now: Timestamp) -> Vec<Candidate> {
    let mut streams: BTreeMap<[u8; 16], Vec<&SharedChange>> = BTreeMap::new();
    for c in changes {
        streams.entry(c.stream_id).or_default().push(c);
    }
    streams
        .into_iter()
        .map(|(stream, changes)| {
            let kind = NotificationKind::SharedChange;
            let identifier = format!(
                "{ALERT_PREFIX}{}.{}",
                kind.tag(),
                crate::ids::hex_id(&stream)
            );
            let name = changes.first().map_or("", |c| c.stream.as_str());
            let body = match changes.as_slice() {
                [one] if one.done => format!("“{}” is done", one.title),
                [one] => format!("“{}” changed", one.title),
                many => format!("{} tasks changed", many.len()),
            };
            let mut a = alert(identifier, kind, now)
                .saying(name, body)
                .linked("sunrise://shared");
            a.count = u32::try_from(changes.len()).ok();
            a
        })
        .collect()
}

/// The alerts to post now, each once; updates `ledger`.
///
/// With notifications off on this device only a security event is posted: it
/// is always on (§Security events). What else is due stays due, and posts
/// once they are on again. A fresh ledger adopts the security events and the
/// shared changes already held without posting them (see
/// [`super::NotificationLedger`]), and the zone it first sees.
#[must_use]
pub fn raise_alerts(
    policy: &NotificationPolicy,
    inputs: &AlertInputs<'_>,
    ledger: &mut NotificationLedger,
) -> Vec<PlannedNotification> {
    let mut out = Vec::new();
    let quiet = policy.reminders.quiet_hours.as_ref();
    let now = inputs.now;
    let placed = |c: Candidate| -> Option<PlannedNotification> {
        let at = place(now, c.kind, inputs.sessions, quiet, inputs.tz)?;
        let body = c.body.clone();
        Some(PlannedNotification::of(c, &body, at))
    };
    let fresh = !ledger.initialized;
    ledger.initialized = true;
    for event in inputs.events {
        if ledger.posted.insert(security_identifier(event)) && !fresh {
            out.extend(placed(security_alert(event, now)));
        }
    }
    if !policy.enabled {
        return out;
    }

    let stalled = inputs
        .sync
        .and_then(|h| stall(&h, u64::try_from(now.as_millisecond()).unwrap_or(0)));
    match stalled {
        Some(why) if !ledger.stall_raised => {
            ledger.stall_raised = true;
            if policy.is_on(NotificationKind::SyncStalled) {
                let (title, body) = match why {
                    Stall::Refused => (
                        "Sync stopped",
                        "The relay no longer accepts this device. Open Sync Status.",
                    ),
                    Stall::Unacknowledged => (
                        "Sync is stalled",
                        "Changes made here have not reached the relay for 6 hours.",
                    ),
                };
                let kind = NotificationKind::SyncStalled;
                out.extend(placed(
                    alert(alert_identifier(kind), kind, now)
                        .saying(title, body)
                        .linked("sunrise://sync"),
                ));
            }
        }
        Some(_) => {}
        // Cleared silently: the next stall is raised again.
        None => ledger.stall_raised = false,
    }

    if let Some(zone) = inputs.zone {
        let moved = ledger.last_zone.as_deref().is_some_and(|last| {
            TimeZone::get(last).map_or(true, |l| {
                !sunrise_domain::time::same_zone(&l, inputs.tz, now)
            })
        });
        let kind = NotificationKind::TimezoneChanged;
        if moved && policy.is_on(kind) {
            let mut a = alert(alert_identifier(kind), kind, now)
                .saying("Time zone changed", format!("Times now read in {zone}."))
                .linked("sunrise://upcoming");
            a.subject = Some(zone.to_owned());
            out.extend(placed(a));
        }
        ledger.last_zone = Some(zone.to_owned());
    }

    if ledger.shared_seen_ms.is_some() && policy.is_on(NotificationKind::SharedChange) {
        for a in shared_alerts(inputs.shared, now) {
            out.extend(placed(a));
        }
    }
    let newest = inputs.shared.iter().map(|c| c.received_ms).max();
    let floor = ledger
        .shared_seen_ms
        .unwrap_or_else(|| u64::try_from(now.as_millisecond()).unwrap_or(0));
    ledger.shared_seen_ms = Some(newest.map_or(floor, |n| n.max(floor)));
    out
}

/// The alert that `device`, which this is, was removed from the account, the
/// last thing posted here until it is reinstated
/// (`docs/11-adr/0085-every-device-reminds.md` §6). It names no task.
pub(super) fn removal_alert(device: [u8; 16], now: Timestamp) -> PlannedNotification {
    let event = SecurityEvent {
        kind: SecurityEventKind::DeviceRevoked,
        subject: device,
        at_ms: u64::try_from(now.as_millisecond()).unwrap_or(0),
        nickname: None,
        by: None,
        removal: None,
        removed: Vec::new(),
        removals_answered: 0,
        this_device: true,
    };
    let alert = security_alert(&event, now);
    let body = alert.body.clone();
    PlannedNotification::of(alert, &body, now)
}

#[cfg(test)]
mod tests;
