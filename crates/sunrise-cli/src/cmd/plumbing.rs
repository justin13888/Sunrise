//! `sync` and `rebuild`: the vault's plumbing.

use sunrise_cli::i18n::strings;
use sunrise_client_core::sync_health::{findings, nothing_known_missing, Subject, SyncFinding};
use sunrise_client_core::sync_status::status_badge;
use sunrise_core::{Core, RelayRepair};
use sunrise_id::{EntityKind, EntityRef};

use super::CmdResult;

/// `rebuild` — rebuild the vault's projection from its local op log
/// (issue #441).
///
/// Offline, like every verb but `sync` and `attachment`: it reads the log
/// this vault already holds and sends nothing. The whole rebuild is one
/// transaction, so a failure leaves the vault as it was.
pub(super) fn rebuild(core: &Core, rest: &[String]) -> CmdResult {
    if !rest.is_empty() {
        return Err(strings::rebuild::usage().into());
    }
    let report = core.rebuild_projection()?;
    let count = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
    println!("{}", strings::rebuild::done(count(report.ops_replayed)));
    if report.ops_skipped > 0 {
        println!("{}", strings::rebuild::skipped(count(report.ops_skipped)));
    }
    Ok(())
}

/// How long `sync --once` waits for the outbox to empty before giving up.
pub(super) const DEADLINE_MS: u64 = 30_000;

/// `sync [--once] | sync --watch [--rounds <n>]`.
///
/// `--once` (the default) is named for cron and CI in
/// `docs/07-clients/overview.md`. It is a *bounded* wait, not a loop: a job
/// that hangs forever because the relay is down is worse than one that fails,
/// since nothing downstream ever runs. `--watch` is the loop, for a terminal
/// or a service manager; see [`sunrise_cli::watch`].
pub(super) async fn sync(ctx: &super::Ctx<'_>, rest: &[String]) -> CmdResult {
    let core = ctx.core;
    if rest.first().is_some_and(|a| a == "status") {
        return status(ctx).await;
    }
    let watch = rest.first().is_some_and(|a| a == "--watch");
    let rounds = super::flag_value(rest, "--rounds");
    let shape_ok = match rest {
        [] => true,
        [once] => once == "--once" || once == "--watch",
        [w, r, _] => w == "--watch" && r == "--rounds",
        _ => false,
    };
    if !shape_ok {
        return Err(strings::sync::usage().into());
    }
    let Ok(url) = std::env::var(sunrise_cli::livesync::ENV_SYNC_URL) else {
        return Err(strings::sync::needs_url().into());
    };
    sunrise_cli::livesync::relay_origin(&url)?;
    if !watch {
        return once(core).await;
    }
    let rounds = match rounds {
        Some(n) => Some(
            n.parse::<u32>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(strings::sync::usage)?,
        ),
        None => None,
    };
    watch_loop(core, rounds).await
}

/// This vault's sync status now, which the client layer reads as a badge
/// ([`status_badge`]).
async fn sync_status(core: &Core) -> CmdResult<sunrise_core::SyncStatus> {
    match core.query(sunrise_core::Query::SyncStatus).await? {
        sunrise_core::QueryResult::SyncStatus(s) => Ok(s),
        _ => Err(strings::general::unexpected_result().into()),
    }
}

/// What to call a stream of the status: its name here, or what it is. `shared`
/// is whether another account shares it.
fn stream_label(stream_id: [u8; 16], name: Option<&String>, shared: bool) -> String {
    if !shared && stream_id == sunrise_domain::META_DOMAIN_BYTES {
        return strings::sync::account_records();
    }
    name.cloned()
        .unwrap_or_else(|| EntityRef::new(EntityKind::Stream, stream_id).to_str())
}

/// One line per stream whose changes wait for an update of Sunrise
/// (ADR-0083 §4), and one where the relay itself is too old to erase a file.
fn update_lines(status: &sunrise_core::SyncStatus) -> Vec<String> {
    status
        .needs_update
        .iter()
        .map(|s| {
            let shared = s.granter_identity_id.is_some();
            strings::sync::needs_update(&stream_label(s.stream_id, s.name.as_ref(), shared))
        })
        .chain(
            status
                .relay_keeps_files
                .then(strings::sync::relay_keeps_files),
        )
        .collect()
}

/// One line per thing the vault knows about its data (ADR-0086), and one that
/// says so when it knows of nothing missing or forked.
fn finding_lines(status: &sunrise_core::SyncStatus) -> Vec<String> {
    let count = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
    let label = |s: &Subject| stream_label(s.stream_id, s.name.as_ref(), false);
    let mut lines: Vec<_> = findings(status)
        .iter()
        .map(|f| match f {
            SyncFinding::Unfillable => strings::sync::unfillable(),
            SyncFinding::MissingOps { count: n } => strings::sync::missing(count(*n)),
            SyncFinding::Forked(s) => strings::sync::forked(&label(s)),
            SyncFinding::RelayBehind { stream, repair } => {
                let line = match repair {
                    RelayRepair::Sending => strings::sync::relay_behind_sending,
                    RelayRepair::Restored => strings::sync::relay_behind_restored,
                    RelayRepair::Stuck => strings::sync::relay_behind_stuck,
                };
                line(&label(stream))
            }
            SyncFinding::Skipped { count: n } => strings::sync::skipped(count(*n)),
        })
        .collect();
    if nothing_known_missing(status) {
        lines.push(strings::sync::nothing_missing());
    }
    lines
}

/// The code of what became of the changes a relay lost.
const fn repair_code(repair: RelayRepair) -> &'static str {
    match repair {
        RelayRepair::Sending => "sending",
        RelayRepair::Restored => "restored",
        RelayRepair::Stuck => "stuck",
    }
}

/// The badge kind as a stable code.
const fn badge_code(kind: sunrise_client_core::sync_status::SyncBadgeKind) -> &'static str {
    use sunrise_client_core::sync_status::SyncBadgeKind as K;
    match kind {
        K::Checking => "checking",
        K::Synced => "synced",
        K::Sending => "sending",
        K::CatchingUp => "catching_up",
        K::Offline => "offline",
        K::ChangesMissing => "changes_missing",
        K::UpdateNeeded => "update_needed",
        K::Stopped => "stopped",
    }
}

/// `sync status` — this vault's sync badge and outbox depth, offline or not,
/// and the streams that need an update of Sunrise.
async fn status(ctx: &super::Ctx<'_>) -> CmdResult {
    let status = sync_status(ctx.core).await?;
    let b = status_badge(&status);
    if ctx.json {
        let needs_update: Vec<_> = status
            .needs_update
            .iter()
            .map(|s| {
                serde_json::json!({
                    "stream": EntityRef::new(EntityKind::Stream, s.stream_id).to_str(),
                    "name": s.name,
                    "shared": s.granter_identity_id.is_some(),
                })
            })
            .collect();
        let forked: Vec<_> = status
            .forked
            .iter()
            .map(|s| {
                serde_json::json!({
                    "stream": EntityRef::new(EntityKind::Stream, s.stream_id).to_str(),
                    "name": s.name,
                })
            })
            .collect();
        let relay_behind: Vec<_> = status
            .relay_behind
            .iter()
            .map(|s| {
                serde_json::json!({
                    "stream": EntityRef::new(EntityKind::Stream, s.stream_id).to_str(),
                    "name": s.name,
                    "repair": repair_code(s.repair),
                })
            })
            .collect();
        sunrise_cli::json::print(&serde_json::json!({
            "badge": badge_code(b.kind),
            "pending": b.pending,
            "known_incomplete": b.known_incomplete,
            "needs_update": needs_update,
            "relay_keeps_files": status.relay_keeps_files,
            "forked": forked,
            "relay_behind": relay_behind,
            "other_gaps": status.other_gaps,
            "missing": status.missing_ops,
            "skipped": status.skipped,
        }));
    } else {
        println!(
            "{}",
            strings::sync::status(badge_code(b.kind), i64::from(b.pending))
        );
        for line in update_lines(&status)
            .into_iter()
            .chain(finding_lines(&status))
        {
            println!("{line}");
        }
    }
    Ok(())
}

/// Resolves on Ctrl-C, and on `SIGTERM` where there is one, so a service
/// manager's stop is as clean as a person's.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// `sync --watch`: rounds of the bounded wait until stopped.
async fn watch_loop(core: &Core, rounds: Option<u32>) -> CmdResult {
    use sunrise_cli::watch::{run, Backoff, End, Event, Round};
    let end = run(
        Backoff::default(),
        || async {
            match sunrise_client_core::sync::wait_until_caught_up(core, DEADLINE_MS, &mut |_| {})
                .await
            {
                Ok(Ok(())) => Round::Live,
                // The badge says what kind of not-live it is: offline
                // retries on its own, stopped and changes-missing do not.
                Ok(Err(_)) => Round::Failed(match sync_status(core).await {
                    Ok(s) => {
                        let b = status_badge(&s);
                        let mut reason = vec![strings::sync::not_live(
                            badge_code(b.kind),
                            i64::from(b.pending),
                        )];
                        reason.extend(update_lines(&s));
                        reason.join("; ")
                    }
                    Err(e) => e.to_string(),
                }),
                Err(e) => Round::Failed(e.to_string()),
            }
        },
        tokio::time::sleep,
        stop_signal(),
        rounds,
        &mut |e| match e {
            Event::Live => println!("{}", strings::sync::live()),
            Event::Failed { reason, retry_in } => eprintln!(
                "{}",
                strings::sync::retrying(
                    reason,
                    i64::try_from(retry_in.as_secs()).unwrap_or(i64::MAX)
                )
            ),
        },
    )
    .await;
    if end == End::Stopped {
        eprintln!("{}", strings::sync::stopped());
    }
    Ok(())
}

/// One bounded drain, printing each change in the outbox depth.
async fn once(core: &Core) -> CmdResult {
    // Timed against the core's injected clock rather than `Instant`, which
    // the workspace lint bans so that time is never read from two sources.
    let mut last = u32::MAX;
    let waited = sunrise_client_core::sync::wait_until_caught_up(core, DEADLINE_MS, &mut |s| {
        let caught_up = s.outbox_pending == 0 && s.state == sunrise_sync::SyncState::Live;
        if !caught_up && s.outbox_pending != last {
            last = s.outbox_pending;
            println!(
                "{}",
                strings::sync::pending(i64::from(s.outbox_pending), &format!("{:?}", s.state))
            );
        }
    })
    .await?;
    match waited {
        Ok(()) => {
            println!("{}", strings::sync::live());
            // Attachments move beside the session, and exiting ends it.
            let transfers = tokio::time::timeout(
                super::files::TRANSFER_DEADLINE,
                core.attachment_transfers_settled(),
            );
            if super::files::showing_transfers(core, transfers)
                .await
                .is_err()
            {
                eprintln!("{}", strings::attachments::transfers_unfinished());
            }
            // A shared stream's does not hold the account's own sync back.
            let status = sync_status(core).await?;
            for line in update_lines(&status) {
                println!("{line}");
            }
            for line in finding_lines(&status) {
                println!("{line}");
            }
            Ok(())
        }
        Err(last) => Err(not_caught_up(&last, core.sync_last_refusal()).into()),
    }
}

/// Why a bounded wait did not end `Live`: the state that ended it early,
/// named by its badge code; the code the relay refused the latest session
/// with, when it ran out its deadline after one; or the deadline alone.
///
/// A refusal does not end the wait early: the driver reconnects after it, and
/// a retryable one such as `RATE_LIMITED` may clear inside the deadline.
pub(super) fn not_caught_up(last: &sunrise_core::SyncStatus, refusal: Option<&str>) -> String {
    let seconds = i64::try_from(DEADLINE_MS / 1000).unwrap_or(i64::MAX);
    if sunrise_client_core::sync::ends_the_wait(last.state) {
        let b = status_badge(last);
        let mut out = vec![strings::sync::ended(
            badge_code(b.kind),
            i64::from(b.pending),
        )];
        out.extend(update_lines(last));
        out.join("\n")
    } else if let Some(code) = refusal {
        strings::sync::refused(code, seconds)
    } else {
        strings::sync::timed_out(seconds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_sync::SyncState;

    fn status(state: SyncState, outbox_pending: u32) -> sunrise_core::SyncStatus {
        sunrise_core::SyncStatus {
            state,
            outbox_pending,
            peer_devices: 0,
            last_sync_ms: None,
            replay_applied: 0,
            replay_remaining: None,
            needs_update: Vec::new(),
            other_gaps: false,
            relay_keeps_files: false,
            forked: Vec::new(),
            relay_behind: Vec::new(),
            missing_ops: 0,
            skipped: 0,
        }
    }

    #[test]
    fn what_is_missing_or_forked_is_said_in_words() {
        use sunrise_core::{ForkedStream, RelayBehind};
        let whole = status(SyncState::Disconnected, 0);
        assert_eq!(
            finding_lines(&whole),
            ["sync: nothing is known to be missing"]
        );
        let behind = |repair| RelayBehind {
            stream_id: [7; 16],
            name: Some("Garden".into()),
            repair,
        };
        let s = sunrise_core::SyncStatus {
            missing_ops: 1,
            other_gaps: true,
            skipped: 2,
            forked: vec![ForkedStream {
                stream_id: sunrise_domain::META_DOMAIN_BYTES,
                name: None,
            }],
            relay_behind: [
                RelayRepair::Sending,
                RelayRepair::Restored,
                RelayRepair::Stuck,
            ]
            .map(behind)
            .into(),
            ..status(SyncState::Live, 0)
        };
        assert_eq!(
            finding_lines(&s),
            [
                "sync: the relay dropped changes this device never received; another device may \
                 still hold them",
                "sync: 1 change is missing here; another device has yet to send it",
                "sync: one of your devices has two different histories of your account's records; \
                 a few changes may be on some of your devices only",
                "sync: the relay lost changes to Garden; this device is sending them again",
                "sync: the relay had lost changes to Garden; it has them again",
                "sync: the relay lost changes to Garden that this device cannot send again yet",
                "sync: devices skipped ahead 2 times in numbering changes after a restore; \
                 nothing is missing there",
            ]
        );
    }

    /// A wait that a refusal or a gap ended names that state; only one that
    /// ran out its deadline says it timed out.
    #[test]
    fn a_wait_that_did_not_go_live_says_why() {
        assert_eq!(
            not_caught_up(&status(SyncState::Stopped, 2), None),
            "sync: stopped, so the outbox cannot drain; 2 changes waiting"
        );
        assert_eq!(
            not_caught_up(&status(SyncState::Degraded, 1), None),
            "sync: changes_missing, so the outbox cannot drain; 1 change waiting"
        );
        for state in [
            SyncState::Disconnected,
            SyncState::CatchingUp,
            SyncState::Live,
        ] {
            assert_eq!(
                not_caught_up(&status(state, 3), None),
                strings::sync::timed_out(30),
                "{state:?}"
            );
        }
    }

    /// A wait ended by a newer build's snapshot names each stream an update
    /// brings the changes of (ADR-0083 §4).
    #[test]
    fn a_stream_that_needs_an_update_is_named() {
        let stream =
            |id, granter_identity_id, name: Option<&str>| sunrise_core::StreamNeedsUpdate {
                stream_id: id,
                granter_identity_id,
                name: name.map(str::to_owned),
            };
        let mut last = status(SyncState::Degraded, 0);
        last.needs_update = vec![
            stream([1; 16], None, Some("Garden")),
            stream(sunrise_domain::META_DOMAIN_BYTES, None, None),
            stream([2; 16], Some([9; 16]), None),
        ];
        let unnamed = EntityRef::new(EntityKind::Stream, [2; 16]).to_str();
        assert_eq!(
            not_caught_up(&last, None),
            format!(
                "sync: update_needed, so the outbox cannot drain; 0 changes waiting\n\
                 sync: update Sunrise to receive changes to Garden, which a newer version wrote\n\
                 sync: update Sunrise to receive changes to your account's records, which a newer version wrote\n\
                 sync: update Sunrise to receive changes to {unnamed}, which a newer version wrote"
            )
        );
    }

    /// A relay too old to erase a file is said where sync problems are.
    #[test]
    fn a_relay_that_keeps_deleted_files_is_named() {
        let mut last = status(SyncState::Live, 0);
        assert!(update_lines(&last).is_empty());
        last.relay_keeps_files = true;
        assert_eq!(
            update_lines(&last),
            ["sync: the relay is too old to erase deleted files, and keeps them until it is updated"]
        );
    }

    /// A stream one device wrote two histories in is named by its name, its id or
    /// what it is.
    #[test]
    fn a_forked_stream_is_named() {
        let mut last = status(SyncState::Live, 0);
        assert_eq!(finding_lines(&last), [strings::sync::nothing_missing()]);
        let forked = |stream_id, name: Option<&str>| sunrise_core::ForkedStream {
            stream_id,
            name: name.map(str::to_owned),
        };
        last.forked = vec![
            forked([1; 16], Some("Garden")),
            forked(sunrise_domain::META_DOMAIN_BYTES, None),
        ];
        assert_eq!(
            finding_lines(&last),
            [
                strings::sync::forked("Garden"),
                strings::sync::forked(&strings::sync::account_records()),
            ]
        );
    }

    /// A wait that ran out its deadline after the relay refused the session
    /// names the refusal's code instead of the bare timeout (#1036); a state
    /// that ended the wait early still names that state.
    #[test]
    fn a_wait_the_relay_refused_names_the_code() {
        assert_eq!(
            not_caught_up(&status(SyncState::Disconnected, 2), Some("RATE_LIMITED")),
            "sync: the relay refused the session (RATE_LIMITED); outbox did not drain within 30s"
        );
        assert_eq!(
            not_caught_up(&status(SyncState::Stopped, 2), Some("RATE_LIMITED")),
            "sync: stopped, so the outbox cannot drain; 2 changes waiting"
        );
    }
}
