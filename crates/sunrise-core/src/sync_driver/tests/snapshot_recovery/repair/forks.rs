//! A pin that is of another history than the repairing device's: one device id
//! wrote two ops at one place, and different devices hold each.

use super::*;

/// The titles in `core`'s Inbox, sorted.
pub(super) async fn titles(core: &Core) -> Vec<String> {
    let QueryResult::StreamTasks(tasks) = core.query(Query::Inbox).await.unwrap() else {
        panic!("not tasks")
    };
    let mut titles: Vec<_> = tasks.into_iter().map(|t| t.title).collect();
    titles.sort();
    titles
}

/// #1538: the compactor and the device that repairs its pin hold two sides of a
/// third device's fork. Each record of one is of another history for the other.
/// A repair adds what it has to what is there: neither side leaves the relay,
/// the compactor gets what it lacked, and the two do not take turns after.
#[tokio::test]
async fn a_repair_across_a_fork_adds_and_then_stops() {
    let mut account = Account::of(3).await;
    let (twin, _dir) = account.fork(1).await;
    let [compactor, forked, holder] = &account.devices[..] else {
        unreachable!()
    };
    read(compactor, &write(forked, "One side").await).await;
    read(holder, &write(&twin, "The other").await).await;
    write(holder, "Lacking").await;
    let theirs = record_of(compactor, INBOX);
    let relay = relay_pinning(Some(theirs));
    let mut days = Vec::new();
    let mut sessions = [publisher(compactor, &relay), publisher(holder, &relay)];
    let all = ["Lacking", "One side", "The other"];
    for day in 0..24 {
        account.pass(DAY);
        for (d, it) in sessions.iter_mut().enumerate() {
            it.core.compact_op_log().unwrap();
            acknowledged(it.core);
            it.asked();
            it.tick(MetaRead::Whole).await;
            it.tick(MetaRead::Whole).await;
            if d == 1 && it.asked().2 > 0 {
                days.push(day);
            }
        }
    }
    assert_eq!(titles(holder).await, all);
    assert_eq!(titles(compactor).await, all);
    // Whichever side is pinned, a device that holds neither gets both.
    let fresh = tempfile::tempdir().unwrap();
    let fresh = behind_as(
        9,
        &account.devices[account.founder],
        repair_cfg(&account.clock, fresh.path()),
    )
    .await;
    read_meta(compactor, &fresh).await;
    fresh
        .apply_stream_snapshot(&relay.lock().pinned.clone().unwrap())
        .unwrap();
    assert_eq!(titles(&fresh).await, all);
    assert_eq!(days.len(), 1, "it repaired once, on {days:?}");
}

/// #1538: the holder's side of the fork is the shorter one, so the compactor's
/// record states a place past it and says nothing of the difference. The holder
/// has received an op of the other side, and so knows. It adds its own, once.
#[tokio::test]
async fn the_shorter_side_of_a_fork_is_added_too() {
    let mut account = Account::of(3).await;
    let (twin, _dir) = account.fork(1).await;
    let [compactor, forked, holder] = &account.devices[..] else {
        unreachable!()
    };
    read(holder, &write(&twin, "Shorter").await).await;
    for title in ["Longer", "Longer still"] {
        let ops = write(forked, title).await;
        read(compactor, &ops).await;
        read(holder, &ops).await;
    }
    let relay = relay_pinning(Some(record_of(compactor, INBOX)));
    let mut it = publisher(holder, &relay);
    let mut uploads = 0;
    for _ in 0..12 {
        account.pass(DAY);
        it.tick(MetaRead::Whole).await;
        uploads += it.asked().2;
    }
    assert_eq!(uploads, 1);
    let pinned = it.pinned().unwrap();
    compactor.join_fork(&pinned).unwrap();
    assert_eq!(
        titles(compactor).await,
        ["Longer", "Longer still", "Shorter"]
    );
}

/// #1538: a record with both sides has the frontier of one, so the compactor's
/// next record covers it by all it states. The compactor joins it all the same
/// before it takes its place, or the side that was added would be gone.
#[tokio::test]
async fn the_compactor_keeps_what_a_repair_added() {
    let mut account = Account::of(3).await;
    let (twin, _dir) = account.fork(1).await;
    let [compactor, forked, holder] = &account.devices[..] else {
        unreachable!()
    };
    read(holder, &write(&twin, "The other").await).await;
    read(compactor, &write(forked, "One side").await).await;
    forked.join_fork(&record_of(holder, INBOX)).unwrap();
    let relay = relay_pinning(Some(record_of(forked, INBOX)));
    let mut it = publisher(compactor, &relay);
    account.pass(DAY);
    compactor.compact_op_log().unwrap();
    acknowledged(compactor);
    it.tick(MetaRead::Whole).await;
    assert_eq!(it.asked().2, 1);
    let all = ["One side", "The other"];
    assert_eq!(titles(compactor).await, all);
    let fresh = tempfile::tempdir().unwrap();
    let founder = &account.devices[account.founder];
    let fresh = behind_as(9, founder, repair_cfg(&account.clock, fresh.path())).await;
    read_meta(compactor, &fresh).await;
    let pinned = it.pinned().unwrap();
    fresh.apply_stream_snapshot(&pinned).unwrap();
    assert_eq!(titles(&fresh).await, all);
}

/// #1589: a pin signed by this device is not always this vault's. A second copy
/// of the vault, or this one before it was restored, can have pinned a record
/// that holds the other side of a fork under a frontier this vault covers. It is
/// joined like any member's, or that side would leave the relay unread.
#[tokio::test]
async fn a_pin_a_copy_of_this_vault_wrote_is_joined_before_it_is_replaced() {
    let mut account = Account::of(3).await;
    let (twin, _dir) = account.fork(1).await;
    let (copy, _copy_dir) = account.fork(0).await;
    let [compactor, forked, holder] = &account.devices[..] else {
        unreachable!()
    };
    let one = write(forked, "One side").await;
    read(compactor, &one).await;
    read(&copy, &one).await;
    read(holder, &write(&twin, "The other").await).await;
    copy.join_fork(&record_of(holder, INBOX)).unwrap();
    let theirs = record_of(&copy, INBOX);
    account.pass(DAY);
    compactor.compact_op_log().unwrap();
    acknowledged(compactor);
    let all = ["One side", "The other"];
    assert_eq!(titles(&copy).await, all);
    assert!(crate::engine::covers(&record_of(compactor, INBOX), &theirs));
    let relay = relay_pinning(Some(theirs));
    let mut it = publisher(compactor, &relay);
    it.tick(MetaRead::Whole).await;
    assert_eq!(it.asked().2, 1);
    assert_eq!(titles(compactor).await, all);
    let fresh = tempfile::tempdir().unwrap();
    let founder = &account.devices[account.founder];
    let fresh = behind_as(9, founder, repair_cfg(&account.clock, fresh.path())).await;
    read_meta(compactor, &fresh).await;
    fresh.apply_stream_snapshot(&it.pinned().unwrap()).unwrap();
    assert_eq!(titles(&fresh).await, all);

    // Its own record of the day after is replaced without being read again: this
    // process pinned it, so this vault has all of it.
    account.pass(DAY);
    write(compactor, "The day after").await;
    compactor.compact_op_log().unwrap();
    acknowledged(compactor);
    it.tick(MetaRead::Whole).await;
    assert_eq!(it.asked().2, 1);
}

/// #1538: a compactor of an older build refuses the other history and puts its
/// own record back every day. What that takes out is added again, and since the
/// two would go on every day, the device that repairs does it eight times and then once
/// a week.
#[tokio::test]
async fn a_repair_answers_a_build_that_drops_the_other_side_once_a_week() {
    let mut account = Account::of(3).await;
    let (twin, _dir) = account.fork(1).await;
    let [compactor, forked, holder] = &account.devices[..] else {
        unreachable!()
    };
    read(compactor, &write(forked, "One side").await).await;
    read(holder, &write(&twin, "The other").await).await;
    account.pass(8 * DAY);
    let relay = relay_pinning(None);
    let mut it = publisher(holder, &relay);
    let mut uploads = Vec::new();
    for _ in 0..22 {
        account.pass(DAY);
        relay.lock().pinned = Some(record_of(compactor, INBOX));
        it.tick(MetaRead::Whole).await;
        it.tick(MetaRead::Whole).await;
        uploads.push(it.asked().2);
    }
    let days: Vec<_> = (0..22).filter(|d| uploads[*d] > 0).collect();
    assert_eq!(days, [0, 1, 2, 3, 4, 5, 6, 7, 8, 14, 21]);
    let status = holder.query(Query::SyncStatus).await.unwrap();
    let QueryResult::SyncStatus(status) = status else {
        panic!("not a status")
    };
    let forked: Vec<_> = status.forked.iter().map(|s| s.stream_id).collect();
    assert_eq!(forked, [INBOX]);
}

/// `it` ticks each day for `days` days. Returns how many records it uploaded.
async fn uploads_over(account: &Account, it: &mut Publisher<'_>, days: u32) -> usize {
    it.asked();
    let mut uploads = 0;
    for _ in 0..days {
        account.pass(DAY);
        it.tick(MetaRead::Whole).await;
        uploads += it.asked().2;
    }
    uploads
}

/// #1588: a fork this vault learned of while it caught up from a record, and
/// that nothing it holds shows. The record it pins next has its side, so the
/// repair is done with that and does not start over each day.
#[tokio::test]
async fn a_fork_learned_while_catching_up_is_added_once() {
    let mut account = Account::of(3).await;
    let (twin, _dir) = account.fork(1).await;
    let [compactor, forked, holder] = &account.devices[..] else {
        unreachable!()
    };
    read(holder, &write(&twin, "The other").await).await;
    read(compactor, &write(forked, "One side").await).await;
    write(compactor, "Lacking").await;
    let relay = relay_pinning(Some(record_of(compactor, INBOX)));
    let mut transport = EvictingTransport(Arc::clone(&relay));
    assert_eq!(
        crate::snapshot_sync::recover(holder, &mut transport, INBOX, &mut TriedPins::new()).await,
        crate::snapshot_sync::Recovery::Applied
    );
    // The other side goes on, so its place in the next record is past the one
    // here and says nothing of the difference.
    read(compactor, &write(forked, "One more").await).await;
    relay.lock().pinned = Some(record_of(compactor, INBOX));
    let mut it = publisher(holder, &relay);
    assert_eq!(uploads_over(&account, &mut it, 16).await, 1);
    let all = ["Lacking", "One more", "One side", "The other"];
    assert_eq!(titles(holder).await, all);
    compactor.join_fork(&it.pinned().unwrap()).unwrap();
    assert_eq!(titles(compactor).await, all);
}

/// #1588: the relay pinned the record that adds this side of a fork, and the
/// answer was lost. The pin is then this vault's own, which shows no fork. One
/// more record is pinned for it, and not one a day.
#[tokio::test]
async fn a_fork_whose_pin_was_not_answered_is_added_once_more() {
    let mut account = Account::of(3).await;
    let (twin, _dir) = account.fork(1).await;
    let [compactor, forked, holder] = &account.devices[..] else {
        unreachable!()
    };
    read(compactor, &write(forked, "One side").await).await;
    read(holder, &write(&twin, "The other").await).await;
    let relay = relay_pinning(Some(record_of(compactor, INBOX)));
    let mut it = publisher(holder, &relay);
    account.pass(8 * DAY);
    relay.lock().fails_after = Some(7);
    it.tick(MetaRead::Whole).await;
    {
        let mut relay = relay.lock();
        assert_eq!(relay.fails_after.take(), Some(0), "all but the pin");
        relay.pinned = relay.uploads.last().cloned();
    }
    assert_eq!(uploads_over(&account, &mut it, 12).await, 1);
}

/// #1590: a device back from an absence hands in an edit older than a week. In
/// a stream with a fork, too, it counts as held from when it arrived here: a
/// repair for it now would be one of the eight, and the compactor has had no
/// time to pin it.
#[tokio::test]
async fn an_old_edit_that_just_arrived_in_a_forked_stream_is_not_overdue() {
    let mut account = Account::of(4).await;
    let (twin, _dir) = account.fork(1).await;
    let [compactor, forked, holder, away] = &account.devices[..] else {
        unreachable!()
    };
    read(compactor, &write(forked, "One side").await).await;
    read(holder, &write(&twin, "The other").await).await;
    let old = write(away, "Written offline").await;
    let relay = relay_pinning(Some(record_of(compactor, INBOX)));
    let mut it = publisher(holder, &relay);
    assert_eq!(uploads_over(&account, &mut it, 10).await, 1, "the fork's");
    read(holder, &old).await;
    assert_eq!(uploads_over(&account, &mut it, 6).await, 0);
    assert_eq!(uploads_over(&account, &mut it, 6).await, 1, "overdue now");
}
