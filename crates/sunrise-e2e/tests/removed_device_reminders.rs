//! A device removed from the account stops reminding, and starts again when
//! the removal is taken back (ADR-0085 §6), over a live relay.
//!
//! The removed device learns of both as ops, like every other device, so this
//! is asserted on what [`schedule`] answers it: what the OS should hold, what
//! to withdraw and take off the screen, and what to post.

#![allow(clippy::missing_panics_doc, clippy::doc_markdown)]

use std::sync::Arc;
use std::time::Duration;

use sunrise_client_core::reminders::{
    schedule, ClockStyle, DeliveredNotification, NotificationLedger, PendingNotification, Schedule,
    ScheduleRequest,
};
use sunrise_core::feature::{REVOKE_WITHDRAW_AUTHORITY_FEATURE, REVOKE_WITHDRAW_FEATURE};
use sunrise_core::{Clock, Command, Core, Query, QueryResult, RevokeReason, SystemClock};
use sunrise_domain::{NotificationKind, SunriseTime, TaskDraft};
use sunrise_e2e::{
    open_paired_core, open_synced_core, spawn_relay, wait_live, wait_tasks_converge,
};
use sunrise_id::{EntityKind, EntityRef};

const ROOT: [u8; 32] = [0x38; 32];
const TIMEOUT: Duration = Duration::from_secs(30);

/// What the OS would hold and show after `before`, and one re-plan against it.
async fn replan(core: &Core, before: Option<&Schedule>, shown: &[&str]) -> Schedule {
    let request = ScheduleRequest {
        now_ms: core.now_ms(),
        authorized: true,
        focus_scope: None,
        pending: before.map_or_else(Vec::new, |s| {
            s.planned
                .iter()
                .map(|n| PendingNotification {
                    identifier: n.identifier.clone(),
                    revision: Some(n.revision.clone()),
                })
                .collect()
        }),
        delivered: shown
            .iter()
            .map(|id| DeliveredNotification {
                identifier: (*id).to_owned(),
                occurrence: None,
            })
            .collect(),
        clock: ClockStyle::H24,
        ledger: before.map_or_else(NotificationLedger::new, |s| s.ledger.clone()),
        network_available: true,
    };
    schedule(core, request).await.expect("a plan")
}

/// Wait until `core`'s own device list says whether `device` is revoked.
async fn wait_revoked(core: &Core, device: [u8; 16], revoked: bool) {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    loop {
        let QueryResult::Devices(rows) = core.query(Query::DeviceList).await.expect("devices")
        else {
            panic!("expected Devices");
        };
        if rows
            .iter()
            .any(|d| d.device_id == device && d.revoked == revoked)
        {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the device never read as revoked = {revoked}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_removed_device_goes_quiet_and_a_reinstated_one_reminds_again() {
    let (addr, _relay) = spawn_relay().await;
    let dirs: [_; 3] = std::array::from_fn(|_| tempfile::tempdir().unwrap());
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let founder = open_synced_core(dirs[0].path(), ROOT, addr, clock.clone()).await;
    // A paired device removes B: a removal by the founder rotates the account's
    // identity, and nothing takes that back.
    let a = open_paired_core(dirs[1].path(), &founder, addr, clock.clone()).await;
    let b = open_paired_core(dirs[2].path(), &founder, addr, clock.clone()).await;
    for core in [&founder, &a, &b] {
        wait_live(core, TIMEOUT).await;
    }
    let soon = i64::try_from(a.now_ms()).unwrap() + 3_600_000;
    a.submit(Command::CreateTask(TaskDraft {
        title: "Divorce lawyer".into(),
        planned_at: Some(SunriseTime::instant(
            jiff::Timestamp::from_millisecond(soon).unwrap(),
        )),
        ..TaskDraft::default()
    }))
    .await
    .expect("create task");
    wait_tasks_converge(&a, &b, 1, TIMEOUT).await;

    let before = replan(&b, None, &[]).await;
    let reminds = |s: &Schedule| {
        s.planned
            .iter()
            .any(|n| n.kind == NotificationKind::TaskReminder)
    };
    assert!(reminds(&before));

    wait_revoked(&a, b.device_id(), false).await;
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while ![REVOKE_WITHDRAW_FEATURE, REVOKE_WITHDRAW_AUTHORITY_FEATURE]
        .iter()
        .all(|f| a.devices_lacking_feature(f).is_ok_and(|l| l.is_empty()))
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the devices never told A what they support"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let b_ref = EntityRef::new(EntityKind::Device, b.device_id());
    a.submit(Command::RevokeDevice {
        device_id: b_ref,
        reason: RevokeReason::Lost,
    })
    .await
    .expect("revoke B");
    wait_revoked(&b, b.device_id(), true).await;

    // Everything pending and shown goes, alerts included, and one alert with
    // no task's title says why.
    let own = format!("sunrise.alert.device_revoked.{b_ref}");
    let shown = [
        "sunrise.notify.task_reminder.x",
        "sunrise.alert.place_arrival",
    ];
    let quiet = replan(&b, Some(&before), &shown).await;
    assert_eq!(quiet.planned.len(), 0, "nothing is scheduled");
    assert_eq!(quiet.changes.cancel.len(), before.planned.len());
    assert_eq!(quiet.changes.clear, shown);
    let [alert] = quiet.alerts.as_slice() else {
        panic!("one alert, not {:?}", quiet.alerts);
    };
    assert_eq!(alert.identifier, own);
    assert_eq!(
        alert.body,
        "This device was removed from your account. Reminders have stopped here."
    );
    // Said once, and left on screen.
    let again = replan(&b, Some(&quiet), &[&own]).await;
    assert!(again.planned.is_empty() && again.alerts.is_empty());
    assert!(again.changes.clear.is_empty());

    a.submit(Command::WithdrawRevocation { device_id: b_ref })
        .await
        .expect("withdraw B's revocation");
    wait_revoked(&b, b.device_id(), false).await;
    let back = replan(&b, Some(&again), &[&own]).await;
    assert!(reminds(&back), "a reinstated device plans again");
    assert_eq!(back.changes.clear, [own.as_str()]);
    assert!(back
        .alerts
        .iter()
        .all(|n| n.kind != NotificationKind::DeviceRevoked));

    // Removed a second time, it says so a second time.
    a.submit(Command::RevokeDevice {
        device_id: b_ref,
        reason: RevokeReason::Lost,
    })
    .await
    .expect("revoke B again");
    wait_revoked(&b, b.device_id(), true).await;
    assert_eq!(replan(&b, Some(&back), &[]).await.alerts.len(), 1);
}
