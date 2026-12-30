//! `reminders [plan|kinds|on|off]`: this device's notification schedule,
//! every kind of the catalog (`docs/08-features/notifications.md`), and its
//! toggles.
//!
//! The plan is the client layer's ([`sunrise_client_core::reminders::schedule`]),
//! so the CLI shows what the apps would hand their OS. A terminal posts
//! nothing, so printing an alert is what showing it means here: the ledger
//! that remembers what was shown is kept beside the vault
//! ([`LEDGER_FILE`]), and an alert printed once is not printed again.

use std::path::Path;

use sunrise_cli::i18n::strings;
use sunrise_client_core::reminders::{
    self, ClockStyle, IdentityNotice, NotificationLedger, PlannedNotification, ScheduleRequest,
};
use sunrise_core::{Command, Query, QueryResult};
use sunrise_domain::{NotificationKind, ReminderKind, UnscheduledReminder};

use super::{CmdResult, Ctx};

/// The ledger's file name inside the vault directory. It holds ids, a zone
/// name and a fingerprint, no content, so it is not sealed.
pub(super) const LEDGER_FILE: &str = "notification-ledger.json";

/// The name a reminder's source is printed under. A kind name, not prose.
const fn kind_name(kind: ReminderKind) -> &'static str {
    match kind {
        ReminderKind::Task => "task",
        ReminderKind::Block => "block",
        ReminderKind::Routine => "routine",
    }
}

fn load_ledger(vault_dir: &Path) -> NotificationLedger {
    let json = std::fs::read_to_string(vault_dir.join(LEDGER_FILE)).ok();
    NotificationLedger::from_json(json.as_deref())
}

/// The plan for this device: what it would hand the OS, and the alerts it
/// would post now.
async fn plan(ctx: &Ctx<'_>) -> CmdResult<reminders::Schedule> {
    let QueryResult::Preferences(prefs) = ctx.core.query(Query::Preferences).await? else {
        return Err(strings::general::unexpected_result().into());
    };
    let time_format = prefs
        .iter()
        .find(|p| p.key == "time_format")
        .and_then(|p| match &p.value {
            Some(sunrise_domain::PrefValue::Text(t)) => Some(t.clone()),
            _ => None,
        });
    let req = ScheduleRequest {
        now_ms: ctx.core.now_ms(),
        // A terminal has no notification permission to refuse.
        authorized: true,
        focus_scope: None,
        // Nothing is held by an OS on this surface, so the reconciliation
        // against it is everything desired.
        pending: Vec::new(),
        delivered: Vec::new(),
        // `locale` reads as 24-hour on a terminal: there is no OS locale
        // setting to ask, and 24-hour is what every other time here prints.
        clock: ClockStyle::from_time_format(time_format.as_deref(), true),
        ledger: load_ledger(ctx.vault_dir),
        // A terminal cannot ask; the stall rule then reads the outbox's age.
        network_available: true,
    };
    let s = reminders::schedule(ctx.core, req).await?;
    std::fs::write(ctx.vault_dir.join(LEDGER_FILE), s.ledger.to_json())?;
    Ok(s)
}

/// The source of a planned notification that is a reminder: a task, a routine
/// occurrence or a block at its time.
const fn reminder_source(kind: NotificationKind) -> Option<ReminderKind> {
    match kind {
        NotificationKind::TaskReminder => Some(ReminderKind::Task),
        NotificationKind::RoutineDue => Some(ReminderKind::Routine),
        NotificationKind::BlockStart => Some(ReminderKind::Block),
        _ => None,
    }
}

fn reminder_json(n: &PlannedNotification) -> Option<serde_json::Value> {
    Some(serde_json::json!({
        "identifier": n.identifier,
        "fire_at_ms": n.fire_at_ms,
        "kind": kind_name(reminder_source(n.kind)?),
        "entity": n.entity.map(|e| e.to_str()),
        "title": n.title,
        "body": n.body,
    }))
}

/// The next wind-down of the plan, with the sleep time it counts back from.
async fn wind_down_json(
    ctx: &Ctx<'_>,
    planned: &[PlannedNotification],
) -> CmdResult<serde_json::Value> {
    let next = planned
        .iter()
        .find(|n| n.kind == NotificationKind::WindDown);
    let Some((n, date)) = next.and_then(|n| Some((n, n.occurrence.parse().ok()?))) else {
        return Ok(serde_json::Value::Null);
    };
    let QueryResult::DaySchedule(day) = ctx
        .core
        .query(Query::DaySchedule {
            at_ms: ctx.core.now_ms(),
        })
        .await?
    else {
        return Err(strings::general::unexpected_result().into());
    };
    let night = sunrise_domain::wind_down_at(&day.schedule, date, &ctx.reader(), 0)
        .ok()
        .flatten();
    Ok(serde_json::json!({
        "identifier": n.identifier,
        "date": date.to_string(),
        "fire_at_ms": n.fire_at_ms,
        "sleep_at_ms": night.map(|w| w.sleep_at.as_millisecond()),
    }))
}

/// The title and the line of a notification. What happened to the account identity comes
/// in parts, and the sentence is the catalog's.
fn said(n: &PlannedNotification) -> (String, String) {
    n.notice
        .as_ref()
        .map_or_else(|| (n.title.clone(), n.body.clone()), said_of_the_identity)
}

fn said_of_the_identity(notice: &IdentityNotice) -> (String, String) {
    use strings::common::identity_notice as words;
    let name = |n: &Option<String>| n.clone().unwrap_or_else(words::a_device);
    match notice {
        IdentityNotice::Replaced { by } => {
            (words::replaced_title(), words::replaced_body(&name(by)))
        }
        IdentityNotice::Contested {
            by,
            this_device,
            removed,
            removal,
        } => {
            let mut body = if *this_device {
                words::contested_own_body()
            } else {
                words::contested_body(&name(by))
            };
            if !removed.is_empty() {
                let mut said: Vec<String> = removed
                    .iter()
                    .map(|r| words::contested_removed_by(&r.by, &r.devices.join(", ")))
                    .collect();
                said.extend([words::contested_not_counted(), body]);
                body = said.join(" ");
            }
            if let Some(removal) = removal {
                let name = name(by);
                let how = match &removal.by {
                    _ if removal.here => words::contested_maker_removed_here(&name),
                    Some(by) if removal.remover_removed => {
                        words::contested_maker_removed_both(by, &name)
                    }
                    Some(by) => words::contested_maker_removed_by(by, &name),
                    None => words::contested_maker_removed(&name),
                };
                body = format!("{how} {body}");
            }
            (words::contested_title(), body)
        }
        IdentityNotice::Refused {
            by,
            removed_by,
            removed_here,
            remover_removed,
        } => {
            let by = name(by);
            let body = match removed_by {
                _ if *removed_here => words::refused_here_body(&by),
                Some(remover) if *remover_removed => words::refused_both_body(remover, &by),
                Some(remover) => words::refused_by_body(remover, &by),
                None => words::refused_body(&by),
            };
            (words::refused_title(), body)
        }
        IdentityNotice::Doubted {
            by,
            removed_by,
            remover_removed,
        } => {
            let by = name(by);
            let body = match removed_by {
                Some(remover) if *remover_removed => words::doubted_both_body(&by, remover),
                Some(remover) => words::doubted_by_body(&by, remover),
                None => words::doubted_body(&by),
            };
            (words::doubted_title(&by), body)
        }
        IdentityNotice::RemovalUnfinished { device } => {
            let name = name(device);
            (
                words::unfinished_title(&name),
                words::unfinished_body(&name),
            )
        }
    }
}

fn notification_json(n: &PlannedNotification) -> serde_json::Value {
    let (title, body) = said(n);
    serde_json::json!({
        "identifier": n.identifier,
        "kind": n.kind.tag(),
        "fire_at_ms": n.fire_at_ms,
        "deferred_from_ms": n.deferred_from_ms,
        "entity": n.entity.map(|e| e.to_str()),
        // A device as `sunrise devices` names it.
        "device": n
            .entity
            .filter(|e| e.kind() == sunrise_id::EntityKind::Device)
            .map(|e| sunrise_client_core::ids::hex_id(e.bytes())),
        "subject": n.subject,
        "count": n.count,
        "title": title,
        "body": body,
        "link": n.link,
        "level": n.level,
        "actions": n.actions,
    })
}

/// One reminder the plan could not place, as `reminders plan --json` prints
/// it under `unscheduled` (`docs/07-clients/overview.md` §JSON output).
fn unscheduled_json(u: &UnscheduledReminder) -> serde_json::Value {
    serde_json::json!({
        "entity": u.entity.to_str(),
        "kind": kind_name(u.kind),
        "reason": u.reason.to_string(),
    })
}

/// `reminders [plan|kinds|on <kind>...|off <kind>...] [--device]`.
pub(super) async fn reminders(ctx: &Ctx<'_>, rest: &[String]) -> CmdResult {
    let words = super::positionals(rest, &[], &["--device"]);
    match words.first().map(String::as_str) {
        None | Some("plan") => print_plan(ctx).await,
        Some("kinds") => kinds(ctx).await,
        Some(verb @ ("on" | "off")) => toggle(ctx, verb == "on", &words[1..], rest).await,
        Some(other) => Err(strings::reminders::usage(other).into()),
    }
}

/// `reminders kinds`: every kind of the catalog, whether it is on here, and
/// how it is delivered.
async fn kinds(ctx: &Ctx<'_>) -> CmdResult {
    let policy = reminders::read_policy(ctx.core).await?;
    let entries = NotificationKind::ALL.map(|kind| (kind, policy.is_on(kind)));
    if ctx.json {
        sunrise_cli::json::print(&serde_json::json!(entries
            .iter()
            .map(|(kind, on)| serde_json::json!({
                "kind": kind.tag(),
                "enabled": on,
                "always": kind.is_security(),
                "key": kind.enabled_key(),
                "level": kind.level(),
                "delivery": kind.delivery(),
                "audience": kind.audience(),
                "actions": kind.actions(),
            }))
            .collect::<Vec<_>>()));
        return Ok(());
    }
    for (kind, on) in entries {
        let state = match (kind.is_security(), on) {
            (true, _) => "always",
            (false, true) => "on",
            (false, false) => "off",
        };
        println!(
            "{:<20} {:<7} {}",
            kind.tag(),
            state,
            serde_json::to_value(kind.audience())
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default()
        );
    }
    Ok(())
}

/// `reminders on|off <kind>... [--device]`: set each kind's `.enabled` key,
/// for the account or, with `--device`, for this device only.
async fn toggle(ctx: &Ctx<'_>, on: bool, names: &[String], rest: &[String]) -> CmdResult {
    if names.is_empty() {
        return Err(strings::reminders::toggle_usage().into());
    }
    let mut keys = Vec::new();
    for name in names {
        let kind = NotificationKind::from_tag(name)
            .ok_or_else(|| strings::reminders::unknown_kind(name))?;
        let key = kind
            .enabled_key()
            .ok_or_else(|| strings::reminders::always_on(name))?;
        keys.push(key);
    }
    for key in keys {
        let spec =
            sunrise_domain::pref_spec(key).ok_or_else(strings::general::unexpected_result)?;
        let target = super::settings::target(spec.scope, super::has(rest, "--device"));
        // A preference, like `prefs set`: not recorded for undo.
        ctx.core
            .submit(Command::SetPreference {
                key: key.to_owned(),
                value: sunrise_domain::PrefValue::Bool(on),
                target,
            })
            .await?;
        println!("{key} = {on}");
    }
    Ok(())
}

/// `reminders [plan]`: this device's schedule, as the client layer plans it
/// for an OS: every kind in one list, earliest first and capped at what an OS
/// holds, with the body each would show, the ones it could not place with
/// why, and the alerts it posts now.
async fn print_plan(ctx: &Ctx<'_>) -> CmdResult {
    let s = plan(ctx).await?;
    let reader = ctx.reader();
    if ctx.json {
        sunrise_cli::json::print(&serde_json::json!({
            "enabled": s.policy.enabled,
            "zone_unknown": s.zone_unknown,
            "device_removed": s.device_removed,
            "planned": s.planned.iter().filter_map(reminder_json).collect::<Vec<_>>(),
            "unscheduled": s.unscheduled.iter().map(unscheduled_json).collect::<Vec<_>>(),
            "wind_down": wind_down_json(ctx, &s.planned).await?,
            "catalog": s.planned.iter().filter(|n| reminder_source(n.kind).is_none())
                .map(notification_json).collect::<Vec<_>>(),
            "alerts": s.alerts.iter().map(notification_json).collect::<Vec<_>>(),
        }));
        return Ok(());
    }
    if !s.policy.enabled {
        eprintln!(
            "{}",
            strings::general::note(&strings::reminders::disabled())
        );
    }
    if s.device_removed {
        eprintln!("{}", strings::general::note(&strings::reminders::removed()));
    }
    if s.zone_unknown {
        eprintln!("{}", strings::general::note(&strings::tz::unknown_note()));
    }
    let at = |ms: i64| {
        sunrise_client_core::vocab::instant_at(u64::try_from(ms).unwrap_or(0))
            .to_zoned(reader.clone())
            .strftime("%Y-%m-%d %H:%M")
            .to_string()
    };
    for n in s.alerts.iter().chain(&s.planned) {
        let entity = n.entity.map(|e| e.to_str() + "  ").unwrap_or_default();
        println!(
            "{}  {:<16} {entity}{}  {}",
            at(n.fire_at_ms),
            n.kind.tag(),
            n.title,
            n.body
        );
    }
    for u in &s.unscheduled {
        eprintln!(
            "{}",
            strings::general::note(&strings::reminders::unscheduled(
                &u.entity.to_str(),
                &u.reason.to_string()
            ))
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::test_support::keys;

    /// A notice says who removed whom, and a question about a list says it first.
    #[test]
    fn a_notice_names_who_removed_the_maker() {
        use sunrise_core::alerts::{Removal, RemovedBy};
        let laptop = || Some("Laptop".to_owned());
        let phone = || Some("Phone".to_owned());
        let refused = |both| {
            said_of_the_identity(&IdentityNotice::Refused {
                by: laptop(),
                removed_by: phone(),
                removed_here: false,
                remover_removed: both,
            })
        };
        assert!(refused(false).1.contains("Phone removed Laptop"));
        assert!(refused(true).1.contains("Phone removed Laptop"));
        let contested = |by, here, remover_removed| {
            let notice = IdentityNotice::Contested {
                by: laptop(),
                this_device: false,
                removed: vec![RemovedBy {
                    by: "Laptop".to_owned(),
                    by_maker: true,
                    devices: vec!["Tablet".to_owned()],
                }],
                removal: Some(Removal {
                    by,
                    here,
                    remover_removed,
                }),
            };
            said_of_the_identity(&notice).1
        };
        let by_phone = contested(phone(), false, false);
        assert!(by_phone.starts_with("Phone removed Laptop. Laptop removed Tablet. "));
        assert!(contested(phone(), false, true).contains("Phone was removed as well"));
        assert!(contested(None, true, false).starts_with("You removed Laptop"));
        assert!(contested(None, false, false).starts_with("Laptop was removed"));
    }

    /// `docs/07-clients/overview.md` §JSON output: an `unscheduled` entry of
    /// `reminders plan` is `{entity, kind, reason}`. Only a reminder whose
    /// time has no instant is one, which a fresh vault never holds, so the
    /// binary test never sees it.
    #[test]
    fn an_unscheduled_reminder_prints_exactly_the_documented_keys() {
        let entity = sunrise_id::EntityRef::new(sunrise_id::EntityKind::Task, [3; 16]);
        let j = unscheduled_json(&UnscheduledReminder {
            entity,
            kind: ReminderKind::Task,
            reason: sunrise_domain::Unresolvable::UnknownKind {
                kind: "lunar".into(),
            },
        });
        assert_eq!(keys(&j), ["entity", "kind", "reason"]);
        assert_eq!(j["entity"], entity.to_str());
        assert_eq!(j["kind"], "task");
    }
}
