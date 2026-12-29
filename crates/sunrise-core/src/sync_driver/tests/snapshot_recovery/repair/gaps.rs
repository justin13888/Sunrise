//! A compactor that lacks a digest and no edit: it writes no record above that
//! gap, and the other members take turns at writing it (#1607).

use super::forks::titles;
use super::refused::strangers_record;
use super::*;
use crate::core::NoSeal;
use crate::engine::PinMayLack;

/// An account of `n` whose compactor holds the later digest of the next device
/// and not the one before, and has acknowledged every edit.
async fn gapped(n: u8) -> Account {
    let account = Account::of(n).await;
    let (compactor, others) = account.devices.split_first().unwrap();
    let author = &others[0];
    let send = |ops: Vec<Vec<u8>>, from: usize| {
        let to: Vec<_> = (0..=others.len()).filter(|d| *d != from).collect();
        let devices = &account.devices;
        async move {
            for d in to {
                read(&devices[d], &ops).await;
            }
        }
    };
    let digests = |core: &Core| {
        core.sync_publish_due_digests();
        let ops = unsent(core, INBOX);
        acknowledged(core);
        ops
    };
    send(write(author, "Theirs").await, 1).await;
    // The relay evicts this one before the compactor reads it.
    let lost = digests(author);
    assert_eq!(lost.len(), 1);
    for other in &others[1..] {
        read(other, &lost).await;
    }
    account.pass(DAY);
    send(write(compactor, "Its own").await, 0).await;
    send(digests(author), 1).await;
    send(digests(compactor), 0).await;
    compactor.compact_op_log().unwrap();
    assert_eq!(compactor.can_seal(INBOX).unwrap(), Some(NoSeal::Unstated));
    account
}

/// The days each of `sessions` asked for the pin on, and those it uploaded a
/// record on, of `days` in which nobody writes.
async fn idle(
    account: &Account,
    sessions: &mut [Publisher<'_>],
    days: u32,
) -> (Vec<Vec<u32>>, Vec<Vec<u32>>) {
    let mut asked = vec![Vec::new(); sessions.len()];
    let mut uploaded = asked.clone();
    for day in 1..=days {
        account.pass(DAY);
        for (d, it) in sessions.iter_mut().enumerate() {
            it.asked();
            it.tick(MetaRead::Whole).await;
            it.tick(MetaRead::Whole).await;
            let (asks, _, uploads) = it.asked();
            if asks > 0 {
                asked[d].push(day);
            }
            if uploads > 0 {
                uploaded[d].push(day);
            }
        }
    }
    (asked, uploaded)
}

/// #1607: the first member after the compactor writes the record a week after
/// the digest came, once, and the next finds it a day later. Where the first is
/// away, or is of `core-v0.2.0` and repairs nothing, the next one writes it.
#[tokio::test]
async fn the_members_take_turns_at_the_record_a_compactor_cannot_write() {
    for away in [false, true] {
        let account = gapped(4).await;
        let relay = relay_pinning(None);
        let from = if away { 2 } else { 1 };
        let mut sessions: Vec<_> = account.devices[from..]
            .iter()
            .map(|core| publisher(core, &relay))
            .collect();
        let (_, uploaded) = idle(&account, &mut sessions, 12).await;
        let writers: Vec<_> = uploaded.iter().filter(|days| !days.is_empty()).collect();
        assert_eq!(writers.len(), 1, "away {away}: {uploaded:?}");
        assert_eq!(uploaded[0].len(), 1, "away {away}: {uploaded:?}");
        // The compactor catches up from it, and writes its own again.
        let compactor = &account.devices[0];
        let mut transport = EvictingTransport(Arc::clone(&relay));
        let mut tried = TriedPins::new();
        crate::snapshot_sync::recover(compactor, &mut transport, INBOX, &mut tried).await;
        assert_eq!(compactor.can_seal(INBOX).unwrap(), None);
        assert_eq!(titles(compactor).await, ["Its own", "Theirs"]);
    }
}

/// An account of three in which every device has the last edit and the others'
/// digests of it, which nobody acknowledges.
async fn idle_account() -> Account {
    let account = Account::of(3).await;
    let [compactor, one, two] = &account.devices[..] else {
        unreachable!()
    };
    let task = write(compactor, "The last edit").await;
    for core in [one, two] {
        read(core, &task).await;
    }
    for core in &account.devices {
        core.sync_publish_due_digests();
        let ops = unsent(core, INBOX);
        acknowledged(core);
        for other in account
            .devices
            .iter()
            .filter(|other| other.device_id() != core.device_id())
        {
            read(other, &ops).await;
        }
    }
    account
}

/// #1607: the members of an idle account never acknowledge each other's last
/// digests, which is what a compactor with a gap looks like from outside. Each
/// asks for the pin twice in three weeks, and not once a day, and uploads
/// nothing.
#[tokio::test]
async fn an_idle_account_asks_for_a_pin_less_and_less() {
    let account = idle_account().await;
    let relay = relay_pinning(Some(record_of(&account.devices[0], INBOX)));
    let mut sessions = [
        publisher(&account.devices[1], &relay),
        publisher(&account.devices[2], &relay),
    ];
    let (asked, uploaded) = idle(&account, &mut sessions, 21).await;
    assert_eq!(asked, [vec![7, 14], vec![8, 16]]);
    assert_eq!(uploaded, [[0; 0]; 2]);
}

/// ADR-0084 §2: a look for a digest that ends in a doubt counts for an hour,
/// however long after its time it was made, and also where the next attempt does
/// not reach the relay. The session after it looks twice, and replaces the pin.
#[tokio::test]
async fn a_doubted_look_for_a_digest_counts_for_an_hour() {
    for down in [false, true] {
        let mut account = idle_account().await;
        let theirs = strangers_record().await;
        let relay = relay_pinning(Some(theirs.clone()));
        let stands = || relay.lock().pinned.as_ref() == Some(&theirs);
        // The look was due two days ago. The session ends before a second one.
        account.pass(9 * DAY);
        let mut it = publisher(&account.devices[1], &relay);
        it.tick(MetaRead::Whole).await;
        assert!(it.asked().0 > 0 && stands(), "it asks, and is in doubt");

        account.restart(1).await;
        let mut it = publisher(&account.devices[1], &relay);
        account.pass(HOUR / 2);
        it.tick(MetaRead::Whole).await;
        assert_eq!(it.asked().0, 0, "within the hour");
        account.pass(HOUR / 2);
        if down {
            relay.lock().fails_after = Some(0);
            it.tick(MetaRead::Whole).await;
            relay.lock().fails_after = None;
            assert!(stands());
            account.pass(HOUR / 2);
        }
        it.tick(MetaRead::Whole).await;
        assert!(stands(), "down {down}: one look");
        it.tick(MetaRead::Whole).await;
        assert!(!stands(), "down {down}: two");
    }
}

/// The wait for a digest doubles from a week to two, each turn is a day later
/// and a week at most, and a look stamped by a clock put back since does not
/// put the next one off.
#[test]
fn a_digest_is_looked_into_after_longer_and_longer() {
    let policy = crate::engine::CompactionPolicy::default();
    let first = |turn, looked: u64| {
        let since_ms = 100 * DAY;
        let lacks = PinMayLack::Digest { since_ms, turn };
        let due = |day: &u64| lacks.is_due(&policy, looked * DAY, since_ms + day * DAY);
        (0..60).find(due)
    };
    assert_eq!(first(0, 0), Some(7));
    assert_eq!(first(2, 0), Some(9));
    assert_eq!(first(40, 0), Some(14));
    assert_eq!(first(0, 150), Some(7), "the clock was put back");
    let after = |looked: u64| {
        let lacks = PinMayLack::Digest {
            since_ms: 100 * DAY,
            turn: 0,
        };
        let due = |day: &u64| lacks.is_due(&policy, looked * DAY, day * DAY);
        (looked..200).find(due)
    };
    assert_eq!(after(107), Some(114));
    assert_eq!(after(114), Some(128));
    assert_eq!(after(128), Some(142));
    assert!(PinMayLack::Ops.is_due(&policy, 107 * DAY, 107 * DAY));
    assert!(!PinMayLack::Nothing.is_due(&policy, 0, 200 * DAY));
}
