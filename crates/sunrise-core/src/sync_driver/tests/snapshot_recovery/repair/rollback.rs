//! A relay that lost ops it had, as one restored from a backup has (ADR-0086).

use super::super::relay::Drops;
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

/// A device that leapt over what its restore lost asks the relay for its own ops
/// below the leap until a replay has ended, and then for none of them again. A
/// restore is made while the vault is closed, so each start asks once more.
#[tokio::test(start_paused = true)]
async fn a_device_that_leapt_asks_once_for_what_its_restore_lost() {
    let mut account = Account::of(1).await;
    let core = &account.devices[0];
    let me = core.device_id();
    let asks = |core: &Core| {
        let entries = core.sync_subscribe_entries().unwrap();
        let inbox = entries.into_iter().find(|e| e.stream_id == INBOX).unwrap();
        let mine = inbox.cursors.iter().find(|c| c.device_id == me);
        mine.unwrap().last_applied_seq
    };
    write(core, "In the snapshot").await;
    let prefix = asks(core);
    let leap = 1_i64 << 20;
    core.db()
        .conn()
        .execute(
            "INSERT INTO own_seq_floor (stream_id, seq) VALUES (x'', ?1)",
            [leap],
        )
        .unwrap();
    write(core, "After the restore").await;
    assert_eq!(asks(core), prefix, "what is between may be on the relay");

    let relay = relay_pinning(None);
    connect(core, &relay);
    wait_state(core, SyncState::Live).await;
    assert!(asks(core) > u64::try_from(leap).unwrap());

    account.stop(0).await;
    account.start(0).await;
    assert_eq!(asks(&account.devices[0]), prefix);
}

/// The stream's compactor is due to publish its daily record, which carries what
/// the relay lost as well. The rollback is still said to have happened.
#[tokio::test(start_paused = true)]
async fn a_compactor_whose_own_record_is_due_says_that_the_relay_was_behind() {
    let account = Account::of(2).await;
    let (compactor, writer) = (&account.devices[0], &account.devices[1]);
    read(compactor, &write(writer, "Lost").await).await;
    let relay = relay_without(compactor, writer, 1);
    account.pass(2 * DAY);
    compactor.sync_compact_if_due();
    let due = compactor.snapshots_to_publish().unwrap();
    assert!(due.iter().any(|own| own.stream == INBOX));
    connect(compactor, &relay);
    wait_behind(compactor, &inbox_is(RelayRepair::Restored)).await;
    let pinned = relay.lock().pinned.clone().expect("a record is pinned");
    assert!(crate::engine::covers(&pinned, &record_of(compactor, INBOX)));
}

/// The relay's rate limit is waited out without a word, and then for longer than
/// the pass may wait. The relay is said to be behind through both, until the
/// repair that follows has reached it.
#[tokio::test(start_paused = true)]
async fn a_repair_the_rate_limit_holds_up_is_said_to_be_under_way() {
    let account = Account::of(2).await;
    let (writer, holder) = (&account.devices[0], &account.devices[1]);
    read(holder, &write(writer, "Lost").await).await;
    let relay = relay_without(holder, writer, 1);
    relay.lock().limited = vec![Duration::from_secs(40); 2];
    connect(holder, &relay);
    wait_behind(holder, &inbox_is(RelayRepair::Sending)).await;
    tokio::time::sleep(Duration::from_secs(20)).await;
    assert_eq!(relay.lock().limited.len(), 1, "it waits");
    assert_eq!(
        status(holder).await.relay_behind,
        inbox_is(RelayRepair::Sending)
    );

    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(relay.lock().limited.is_empty(), "it gave up for now");
    assert!(relay.lock().pinned.is_none());
    assert_eq!(
        status(holder).await.relay_behind,
        inbox_is(RelayRepair::Sending)
    );

    account.pass(HOUR);
    tokio::time::sleep(Duration::from_secs(120)).await;
    wait_behind(holder, &inbox_is(RelayRepair::Restored)).await;
    assert!(relay.lock().pinned.is_some());
}

/// The session that queued the lost ops again ends before they are sent. The one
/// after it finds nothing more to queue, and still says when the relay is whole.
#[tokio::test(start_paused = true)]
async fn a_repair_one_session_began_is_settled_by_the_next() {
    let account = Account::of(1).await;
    let core = &account.devices[0];
    let lost = write(core, "Lost").await;
    let relay = relay_without(core, core, lost.len() as u64);
    relay.lock().drops = Some(Drops::EveryBatch);
    connect(core, &relay);
    wait_behind(core, &inbox_is(RelayRepair::Sending)).await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(relay.lock().connects > 2);
    assert_eq!(
        status(core).await.relay_behind,
        inbox_is(RelayRepair::Sending)
    );
    relay.lock().drops = None;
    tokio::time::sleep(Duration::from_secs(60)).await;
    wait_behind(core, &inbox_is(RelayRepair::Restored)).await;
    // This device's digest of the stream may follow it.
    let sent = relay.lock().sent.clone();
    assert_eq!(sent.first(), lost.first());
    assert_eq!(sent.iter().filter(|op| **op == lost[0]).count(), 1);
}

/// A device lost ops it had folded away, and a session of it ends before it can
/// pin a record. What it wrote since raises the relay's head past them, so the
/// next session finds no lag. It still says that the relay is behind, until a
/// record that carries them is pinned.
#[tokio::test(start_paused = true)]
async fn folded_ops_an_earlier_session_missed_are_looked_for_in_a_pin() {
    let account = Account::of(1).await;
    let core = &account.devices[0];
    write(core, "Folded one").await;
    write(core, "Folded two").await;
    core.set_compaction_policy(crate::engine::CompactionPolicy {
        retention_ms: 0,
        known_device_window_ms: 1,
        snapshot_every_ms: 0,
        ..Default::default()
    });
    account.pass(HOUR);
    assert!(core.compact_op_log().unwrap().ops_removed > 0);
    let since = write(core, "Since").await;
    let all = heads_of(core)[&INBOX][&core.device_id()];
    let relay = relay_without(core, core, all);
    relay.lock().drops = Some(Drops::EveryBatch);
    connect(core, &relay);
    wait_behind(core, &inbox_is(RelayRepair::Sending)).await;

    // The op written since is there now, and the relay takes no record yet.
    {
        let mut relay = relay.lock();
        relay.heads = Some(Ok(heads_of(core)));
        relay.fails_after = Some(0);
        relay.drops = None;
    }
    tokio::time::sleep(Duration::from_secs(120)).await;
    assert!(relay.lock().sent.contains(&since[0]));
    assert_eq!(status(core).await.outbox_pending, 0);
    assert_eq!(
        status(core).await.relay_behind,
        inbox_is(RelayRepair::Sending)
    );

    relay.lock().fails_after = None;
    account.pass(HOUR);
    tokio::time::sleep(Duration::from_secs(120)).await;
    wait_behind(core, &inbox_is(RelayRepair::Restored)).await;
    let pinned = relay.lock().pinned.clone().expect("a record is pinned");
    assert!(crate::engine::covers(&pinned, &record_of(core, INBOX)));
}

/// This device can put nothing back, and another one does. It is said here by the
/// next session, which finds the relay's log whole, and within hours by the same
/// one. Either way it is a pin with what was lost that says so.
#[tokio::test(start_paused = true)]
async fn a_repair_another_device_made_is_settled_here() {
    for same_session in [false, true] {
        let account = Account::of(3).await;
        let [writer, holder, other] = &account.devices[..] else {
            panic!("three devices")
        };
        let ops = [write(writer, "One").await, write(writer, "Two").await].concat();
        read(holder, &ops[1..]).await;
        read(other, &ops).await;
        let relay = relay_pinning(None);
        relay.lock().heads = Some(Ok(heads_of(holder)));
        connect(holder, &relay);
        wait_behind(holder, &inbox_is(RelayRepair::Stuck)).await;

        relay.lock().pinned = Some(record_of(other, INBOX));
        if same_session {
            account.pass(2 * HOUR);
        } else {
            let mut relay = relay.lock();
            relay.heads = Some(Ok(heads_of(other)));
            relay.drops = Some(Drops::Once);
        }
        tokio::time::sleep(Duration::from_secs(120)).await;
        wait_behind(holder, &inbox_is(RelayRepair::Restored)).await;
        let connects = if same_session { 1 } else { 2 };
        assert_eq!(relay.lock().connects, connects);
    }
}

/// The relay's op budget is spent, and the batches wait for it. The session that
/// was told so goes on: it is the only one, and another device's edit is read in
/// it before the relay takes a batch.
#[tokio::test(start_paused = true)]
async fn a_session_whose_batches_are_held_still_reads_what_others_wrote() {
    let account = Account::of(2).await;
    let (core, other) = (&account.devices[0], &account.devices[1]);
    let theirs = write(other, "Theirs").await;
    let draft = TaskDraft {
        title: "Held".into(),
        ..Default::default()
    };
    core.submit(Command::CreateTask(draft)).await.unwrap();
    let mine = unsent(core, INBOX);
    let relay = relay_pinning(None);
    relay.lock().op_limit = Some(Duration::from_secs(30));
    connect(core, &relay);
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(relay.lock().op_refusals, 1);

    let batch = OpBatchPayload {
        ops: theirs,
        batch_id: 0,
        stream_id: INBOX,
    };
    let batch = encode_frame(
        MsgKind::OpBatch,
        FrameFlags::EMPTY,
        &batch.encode().unwrap(),
    );
    relay.lock().inbound.push_back(batch.unwrap());
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(inbox_len(core).await, 2, "read while the batch is held");
    assert_eq!(relay.lock().op_refusals, 1, "nor is it sent again yet");
    assert!(relay.lock().sent.is_empty());

    relay.lock().op_limit = None;
    tokio::time::sleep(Duration::from_secs(30)).await;
    assert!(relay.lock().sent.contains(&mine[0]));
    assert_eq!(status(core).await.outbox_pending, 0);
    assert_eq!(relay.lock().connects, 1);
}
