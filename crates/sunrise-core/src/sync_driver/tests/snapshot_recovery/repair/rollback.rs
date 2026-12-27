//! A relay that lost ops it had, as one restored from a backup has (ADR-0086).

use super::*;
use crate::events::SyncStatus;
use crate::events::{RelayBehind, RelayRepair};

/// Heads that say the relay has everything `core` knows of.
fn heads_of(core: &Core) -> sunrise_sync::RelayHeads {
    core.sync_subscribe_entries()
        .unwrap()
        .into_iter()
        .map(|entry| {
            let heads = entry.cursors.iter();
            let heads = heads.map(|c| (c.device_id, c.last_applied_seq)).collect();
            (entry.stream_id, heads)
        })
        .collect()
}

/// A relay that lost `n` ops of `whose` in the Inbox, by what `core` holds.
fn relay_without(core: &Core, whose: &Core, n: u64) -> Relay {
    let mut heads = heads_of(core);
    let head = heads.get_mut(&INBOX).unwrap();
    *head.get_mut(&whose.device_id()).unwrap() -= n;
    let relay = relay_pinning(None);
    relay.lock().heads = Some(Ok(heads));
    relay
}

async fn status(core: &Core) -> SyncStatus {
    match core.query(Query::SyncStatus).await.unwrap() {
        QueryResult::SyncStatus(s) => s,
        other => panic!("expected SyncStatus, got {other:?}"),
    }
}

fn inbox_is(repair: RelayRepair) -> Vec<RelayBehind> {
    vec![RelayBehind {
        stream_id: INBOX,
        name: Some("Inbox".to_owned()),
        repair,
    }]
}

async fn wait_behind(core: &Core, want: &[RelayBehind]) {
    for _ in 0..500 {
        if status(core).await.relay_behind == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never {want:?}: {:?}", status(core).await.relay_behind);
}

/// What this device wrote is sent again, once, and the relay is whole then. It
/// goes in the order it was written in, though all of it is of one millisecond:
/// a relay that got the last alone would seem to have the rest.
#[tokio::test(start_paused = true)]
async fn acknowledged_ops_the_relay_lost_are_sent_again() {
    let account = Account::of(1).await;
    let core = &account.devices[0];
    write(core, "One").await;
    let mut lost = Vec::new();
    for title in ["Two", "Three", "Four", "Five", "Six", "Seven", "Eight"] {
        lost.extend(write(core, title).await);
    }
    let relay = relay_without(core, core, lost.len() as u64);
    connect(core, &relay);
    wait_behind(core, &inbox_is(RelayRepair::Restored)).await;
    wait_state(core, SyncState::Live).await;
    assert_eq!(relay.lock().sent, lost);
    assert_eq!(status(core).await.outbox_pending, 0);
}

/// Nothing is sent to a relay that does not say how far it reaches, since what
/// is sent would hide what it lost. One too old to be asked is sent to as before.
#[tokio::test(start_paused = true)]
async fn nothing_is_sent_before_the_relay_has_said_how_far_it_reaches() {
    let account = Account::of(1).await;
    let core = &account.devices[0];
    let relay = relay_pinning(None);
    relay.lock().heads = Some(Err(()));
    let draft = TaskDraft {
        title: "New".into(),
        ..Default::default()
    };
    core.submit(Command::CreateTask(draft)).await.unwrap();
    connect(core, &relay);
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(relay.lock().connects > 3, "it goes on trying");
    assert!(relay.lock().sent.is_empty());
    relay.lock().heads = None;
    wait_state(core, SyncState::Live).await;
    assert_eq!(relay.lock().sent.len(), 1);
    assert_eq!(status(core).await.relay_behind, []);
}

/// Another device's op is in a record this device pins, at once and not after a
/// week. The next session finds it there and says nothing more.
#[tokio::test(start_paused = true)]
async fn what_another_device_wrote_comes_back_in_a_record() {
    let mut account = Account::of(2).await;
    let (writer, holder) = (&account.devices[0], &account.devices[1]);
    let lost = write(writer, "Lost").await;
    read(holder, &lost).await;
    let relay = relay_without(holder, writer, 1);
    connect(holder, &relay);
    wait_behind(holder, &inbox_is(RelayRepair::Restored)).await;
    wait_state(holder, SyncState::Live).await;
    let pinned = relay.lock().pinned.clone().expect("a record is pinned");
    assert!(crate::engine::covers(&pinned, &record_of(holder, INBOX)));
    assert!(relay.lock().sent.is_empty(), "only its writer sends an op");
    let uploads = relay.lock().uploads.len();

    account.stop(1).await;
    account.start(1).await;
    let holder = &account.devices[1];
    connect(holder, &relay);
    wait_state(holder, SyncState::Live).await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(status(holder).await.relay_behind, []);
    assert_eq!(relay.lock().uploads.len(), uploads);
}

/// A device that holds an op above a gap can state no record, and says that the
/// relay lacks what it has. It puts it back once its gap has closed.
#[tokio::test(start_paused = true)]
async fn a_device_with_a_gap_says_that_it_cannot_put_it_back_yet() {
    let account = Account::of(2).await;
    let (writer, holder) = (&account.devices[0], &account.devices[1]);
    let ops = [write(writer, "One").await, write(writer, "Two").await].concat();
    read(holder, &ops[1..]).await;
    let relay = relay_pinning(None);
    relay.lock().heads = Some(Ok(heads_of(holder)));
    connect(holder, &relay);
    wait_behind(holder, &inbox_is(RelayRepair::Stuck)).await;
    assert!(relay.lock().uploads.is_empty());
    assert!(status(holder).await.missing_ops > 0);
    read(holder, &ops[..1]).await;
    wait_behind(holder, &inbox_is(RelayRepair::Restored)).await;
    assert!(relay.lock().pinned.is_some());
}

/// A vault that knows of an op the relay does not have reads the stream's pin
/// for it, though the relay reported no gap, and is whole.
#[tokio::test(start_paused = true)]
async fn a_hole_the_relay_does_not_know_of_is_filled_from_its_pin() {
    let account = Account::of(3).await;
    let [writer, holder, behind] = &account.devices[..] else {
        panic!("three devices")
    };
    let lost = write(writer, "Lost").await;
    read(holder, &lost).await;
    let names_it = write(holder, "Names it").await;
    read(behind, &names_it).await;
    assert_eq!(status(behind).await.missing_ops, 1);
    let relay = relay_pinning(None);
    connect(behind, &relay);
    wait_state(behind, SyncState::Live).await;
    assert_eq!(inbox_len(behind).await, 1);

    relay.lock().pinned = Some(record_of(holder, INBOX));
    account.pass(2 * HOUR);
    for _ in 0..500 {
        if inbox_len(behind).await == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(inbox_len(behind).await, 2);
    assert_eq!(status(behind).await.missing_ops, 0);
    wait_state(behind, SyncState::Live).await;
}
