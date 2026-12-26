//! A revocation withdrawn by one build for a device of the other: the keys a
//! `HEAD` device seals to the reinstated one, read by whichever build that one
//! runs (ADR-0056 §4, #1550).

use std::sync::Arc;
use std::time::Duration;

use sunrise_core::feature::REVOKE_WITHDRAW_FEATURE;
use sunrise_core::{Clock, Command, RevokeReason, SystemClock, WithdrawalOutcome};
use sunrise_domain::INBOX_STREAM_BYTES;
use sunrise_id::{EntityKind, EntityRef};
use sunrise_server::ServerConfig;

use super::events::{take_head_events, LoggedEvent};
use super::replica::{HeadReplica, Replica};
use super::step::Mode;
use super::{open_pair, Pair, POLL};

/// How long any one wait may take.
const TIMEOUT: Duration = Duration::from_secs(60);

/// C, a `HEAD` device, revokes A, a paired device of the build `mode` names,
/// writes a task A cannot read, withdraws, and writes another. A reads both.
/// Returns the baseline's commit, or `None` in the control run.
///
/// # Panics
/// When A does not end reading both tasks, or logs an op as corruption.
pub async fn reinstatement_crossing(mode: &Mode) -> Option<String> {
    let dir = tempfile::tempdir().expect("tempdir");
    let (addr, relay) = crate::spawn_relay_with(ServerConfig::default(), |s| s).await;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let _ = take_head_events();
    let Pair {
        mut a,
        baseline_ref,
        b,
        device_a,
        ..
    } = open_pair(mode, dir.path(), addr, &clock)
        .await
        .unwrap_or_else(|(_, refusal)| panic!("the account did not open: {refusal:?}"));
    // C and not B: a revocation by the device that created the account rotates
    // the identity, and a withdrawal cannot bring its target back.
    let core_c = crate::open_paired_core(&dir.path().join("c"), &b, addr, clock).await;
    let device_b = b.device_id();
    let mut b = HeadReplica(b);
    let mut c = HeadReplica(Arc::clone(&core_c));
    let inbox = EntityRef::new(EntityKind::Stream, INBOX_STREAM_BYTES);

    wait("C to know both devices and their features", async || {
        c.knows(&[device_a, device_b]).await
            && core_c
                .devices_lacking_feature(REVOKE_WITHDRAW_FEATURE)
                .is_ok_and(|lacking| lacking.is_empty())
            && a.knows(&[core_c.device_id()]).await
    })
    .await;

    let target = EntityRef::new(EntityKind::Device, device_a);
    core_c
        .submit(Command::RevokeDevice {
            device_id: target,
            reason: RevokeReason::Lost,
        })
        .await
        .expect("revoke A");
    let missed = c.create_task("while A was out", None, inbox).await;
    let missed = missed.expect("write while A is out");
    wait("the task to reach B", async || {
        b.task(missed).await.is_some()
    })
    .await;
    assert!(a.task(missed).await.is_none(), "A is cut off");

    let withdrawn = core_c
        .submit(Command::WithdrawRevocation { device_id: target })
        .await
        .expect("withdraw A's revocation");
    assert_eq!(
        withdrawn.withdrawal.map(|w| w.outcome),
        Some(WithdrawalOutcome::Reinstated)
    );
    let since = c.create_task("since A is back", None, inbox).await;
    let since = since.expect("write after the withdrawal");
    wait("A to read what it missed and what came since", async || {
        a.task(missed).await.is_some() && a.task(since).await.is_some()
    })
    .await;

    let mut logged = a.take_events().await;
    logged.extend(take_head_events());
    logged.retain(LoggedEvent::is_corrupt_op);
    assert!(logged.is_empty(), "classed as corrupt: {logged:?}");
    a.close().await;
    Box::new(b).close().await;
    drop(core_c);
    Box::new(c).close().await;
    relay.abort();
    baseline_ref
}

async fn wait(what: &str, mut done: impl AsyncFnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while !done().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(POLL).await;
    }
}
