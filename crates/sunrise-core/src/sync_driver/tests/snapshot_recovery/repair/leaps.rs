//! A device skipped places of its own, and the account goes on writing records
//! (#1650).

use super::*;
use std::collections::HashMap;

mod late;

/// The wait after which nothing can fill a gap any more, in days.
const WAIT: u32 = 37;

/// Three devices, of which the last is not the one that can pair.
async fn of_three() -> Account {
    loop {
        let account = Account::of(3).await;
        if account.founder != 2 {
            return account;
        }
    }
}

/// What an open does to device `i` after a restore that could not read what it
/// replaced: it signs its next op 2^20 places up, in every stream.
fn leaps(core: &Core) {
    core.db()
        .conn()
        .execute(
            "INSERT INTO own_seq_floor (stream_id, seq)
             SELECT x'', MAX(seq) + 1048576 FROM ops WHERE device_id = ?1
             ON CONFLICT(stream_id) DO UPDATE SET seq = excluded.seq",
            [&core.device_id()[..]],
        )
        .unwrap();
}

/// What the relay has had of each of `devices` in the Inbox.
fn relay_heads(devices: &[&Arc<Core>]) -> HashMap<[u8; 16], u64> {
    let last = |core: &Core| {
        let me = core.device_id();
        core.db()
            .conn()
            .query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM ops WHERE stream_id = ?1 AND device_id = ?2",
                [&INBOX[..], &me[..]],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
    };
    let heads = devices.iter().map(|d| (d.device_id(), last(d)));
    heads.map(|(d, n)| (d, u64::try_from(n).unwrap())).collect()
}

/// `n` days in which each of `online` reads what the others say, compacts its log
/// and publishes. Returns how many records of the Inbox each uploaded.
pub(super) async fn days(
    account: &Account,
    online: &[&Arc<Core>],
    relay: &Relay,
    n: u32,
) -> Vec<usize> {
    let mut sessions: Vec<_> = online.iter().map(|core| publisher(core, relay)).collect();
    let mut uploads = vec![0; online.len()];
    for _ in 0..n {
        account.pass(DAY);
        for (d, it) in sessions.iter_mut().enumerate() {
            it.core.compact_op_log().unwrap();
            it.core.sync_publish_due_digests();
            let said = unsent(it.core, INBOX);
            acknowledged(it.core);
            for (_, to) in online.iter().enumerate().filter(|(to, _)| *to != d) {
                read(to, &said).await;
            }
            relay.lock().heads.get_or_insert_with(|| Ok(HashMap::new()));
            if let Some(Ok(all)) = &mut relay.lock().heads {
                let known = all.entry(INBOX).or_insert_with(HashMap::new);
                known.extend(relay_heads(&online[d..=d]));
            }
            it.asked();
            it.tick(MetaRead::Whole).await;
            it.tick(MetaRead::Whole).await;
            uploads[d] += it.asked().2;
            // A session reads the pin for an op it knows it lacks.
            if it.core.streams_with_holes().contains(&INBOX) {
                comes_back(it.core, relay).await;
            }
        }
    }
    uploads
}

/// The wait and three days more, in an account in use: each device writes something
/// once the wait is over.
pub(super) async fn waited_out(account: &Account, online: &[&Arc<Core>], relay: &Relay) {
    days(account, online, relay, WAIT + 1).await;
    for from in online {
        let ops = write(from, USE).await;
        for to in online.iter().filter(|to| !Arc::ptr_eq(from, to)) {
            read(to, &ops).await;
        }
    }
    days(account, online, relay, 2).await;
}

/// The title of a task that says only that a device is in use.
const USE: &str = "Use";

/// The titles of the tasks `core` has, but for [`USE`].
pub(super) async fn edits_of(core: &Core) -> Vec<String> {
    let mut all = titles(core).await;
    all.retain(|t| t != USE);
    all
}

/// A device paired now, which has the keys and the certs, and the pin of the
/// Inbox as all there is to read.
pub(super) async fn paired_later(account: &Account, by: &Arc<Core>, relay: &Relay) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    edits_of(&joins(account, by, relay, dir.path()).await).await
}

/// The device of [`paired_later`], with its vault in `dir`.
async fn joins(account: &Account, by: &Arc<Core>, relay: &Relay, dir: &Path) -> Core {
    let new = behind_as(41, by, repair_cfg(&account.clock, dir)).await;
    for core in std::iter::once(by).chain(&account.devices) {
        for op in core.own_stream_ops(META_STREAM) {
            let _ = new.apply_remote_all(&op).await;
        }
    }
    let pinned = relay.lock().pinned.clone().expect("a record is pinned");
    new.apply_stream_snapshot(&pinned).unwrap();
    new
}

/// The whole path: a restore whose old vault cannot be read, an edit by each
/// device, and more than the relay's 30 days. A device paired after that has every
/// edit.
#[tokio::test]
async fn a_device_paired_long_after_a_leap_has_every_edit() {
    let account = Account::of(3).await;
    let founder = &account.devices[account.founder];
    let [one, two, three] = &account.devices[..] else {
        unreachable!()
    };
    let relay = relay_pinning(None);
    for (from, title) in [(one, "First of one"), (two, "First of two")] {
        let ops = write(from, title).await;
        for to in &account.devices {
            if !Arc::ptr_eq(from, to) {
                read(to, &ops).await;
            }
        }
    }
    let all = [one, two, three];
    days(&account, &all, &relay, 2).await;
    assert!(relay.lock().pinned.is_some());
    leaps(two);
    for (from, title) in [
        (two, "After the restore"),
        (one, "Of one"),
        (three, "Of three"),
    ] {
        let ops = write(from, title).await;
        for to in &account.devices {
            if !Arc::ptr_eq(from, to) {
                read(to, &ops).await;
            }
        }
    }
    let stuck = days(&account, &all, &relay, 30).await;
    assert_eq!(stuck, [0, 0, 0], "an op from inside the gap may still come");
    waited_out(&account, &all, &relay).await;
    let edits = [
        "After the restore",
        "First of one",
        "First of two",
        "Of one",
        "Of three",
    ];
    assert_eq!(paired_later(&account, founder, &relay).await, edits);
    for core in all {
        assert_eq!(core.can_seal(INBOX).unwrap(), None);
        assert_eq!(edits_of(core).await, edits);
    }
}

/// `from` writes a task, and each of `to` reads it.
async fn told(from: &Arc<Core>, title: &str, to: &[&Arc<Core>]) {
    let ops = write(from, title).await;
    for to in to {
        read(to, &ops).await;
    }
}

/// Reads the pin, as a device does that comes back to a relay which has dropped
/// what it missed.
async fn comes_back(core: &Core, relay: &Relay) {
    let mut transport = EvictingTransport(Arc::clone(relay));
    let mut tried = TriedPins::new();
    crate::snapshot_sync::recover(core, &mut transport, INBOX, &mut tried).await;
}

/// A device that has an edit from inside the gap, which the restore lost and no
/// other device read, comes back after the others went on past it. Every device
/// gets the edit, whether the late one has heard of the leap or not, and then
/// nobody goes on uploading.
#[tokio::test]
async fn an_edit_from_inside_a_gap_reaches_everybody_from_a_device_that_was_away() {
    for heard in [false, true] {
        for late in [0, 1, 2] {
            let mut account = Account::of(4).await;
            let here: Vec<_> = (0..4).filter(|d| *d != late).collect();
            let gone = here[0];
            for (from, title) in [(gone, "First"), (here[1], "Of another")] {
                let ops = write(&account.devices[from], title).await;
                for to in (0..4).filter(|to| *to != from) {
                    read(&account.devices[to], &ops).await;
                }
            }
            let (restored, _dir) = account.fork(gone).await;
            let ops = write(&account.devices[gone], "Lost by the restore").await;
            read(&account.devices[late], &ops).await;
            let (founder, d) = (account.founder, &account.devices);
            let (late, one, two) = (&d[late], &d[here[1]], &d[here[2]]);
            leaps(&restored);
            told(&restored, "After the restore", &[one, two]).await;
            if heard {
                read(late, &restored.own_stream_ops(INBOX)).await;
            }
            told(one, "While it was away", &[&restored, two]).await;
            let claim = format!("heard {heard}, late is {}", late.device_id()[0]);
            let relay = relay_pinning(None);
            waited_out(&account, &[&restored, one, two], &relay).await;
            assert!(relay.lock().pinned.is_some(), "{claim}");

            comes_back(late, &relay).await;
            let all = [&restored, one, two, late];
            days(&account, &all, &relay, 14).await;
            let edits = [
                "After the restore",
                "First",
                "Lost by the restore",
                "Of another",
                "While it was away",
            ];
            for core in all {
                assert_eq!(edits_of(core).await, edits, "{claim}");
            }
            let by = if founder == gone {
                &restored
            } else {
                &d[founder]
            };
            assert_eq!(paired_later(&account, by, &relay).await, edits, "{claim}");
            let quiet = days(&account, &all, &relay, 7).await;
            assert!(
                quiet.iter().filter(|n| **n > 0).count() <= 1,
                "{claim}: {quiet:?}"
            );
        }
    }
}

/// A second leap in the log of one device is waited out by itself.
#[tokio::test]
async fn two_leaps_in_one_log_are_each_passed() {
    let account = Account::of(3).await;
    let [one, two, three] = &account.devices[..] else {
        unreachable!()
    };
    let all = [one, two, three];
    let relay = relay_pinning(None);
    told(two, "First", &[one, three]).await;
    leaps(two);
    told(two, "Second", &[one, three]).await;
    days(&account, &all, &relay, 20).await;
    leaps(two);
    told(two, "Third", &[one, three]).await;
    days(&account, &all, &relay, 18).await;
    told(one, USE, &[two, three]).await;
    told(two, USE, &[one, three]).await;
    days(&account, &all, &relay, 2).await;
    assert!(
        one.can_seal(INBOX).unwrap().is_some(),
        "the second is not old"
    );
    waited_out(&account, &all, &relay).await;
    let by = &account.devices[account.founder];
    let edits = ["First", "Second", "Third"];
    assert_eq!(paired_later(&account, by, &relay).await, edits);
}

/// A member that leaps again and again keeps the others from writing records while
/// it is one, and no longer than the wait after it is removed.
#[tokio::test]
async fn a_device_that_makes_gaps_is_waited_out_once_it_is_removed() {
    let account = Account::of(3).await;
    let liar = (0..3).rev().find(|d| *d != account.founder).unwrap();
    let founder = &account.devices[account.founder];
    let other = (0..3)
        .find(|d| *d != liar && *d != account.founder)
        .unwrap();
    let (liar, other) = (&account.devices[liar], &account.devices[other]);
    let relay = relay_pinning(None);
    for week in 0..8 {
        leaps(liar);
        told(liar, &format!("Week {week}"), &[founder, other]).await;
        days(&account, &[founder, other], &relay, 7).await;
    }
    told(founder, "Kept", &[other]).await;
    revoke(founder, liar).await;
    read_meta(founder, other).await;
    waited_out(&account, &[founder, other], &relay).await;
    let later = paired_later(&account, founder, &relay).await;
    assert!(later.contains(&"Kept".to_owned()), "{later:?}");
    assert_eq!(later.len(), 9);
}

/// `core` gives the task called `from` another title. Returns its ops of the Inbox.
async fn renames(core: &Core, from: &str, to: &str) -> Vec<Vec<u8>> {
    let QueryResult::StreamTasks(tasks) = core.query(Query::Inbox).await.unwrap() else {
        panic!("not tasks")
    };
    let task = tasks.into_iter().find(|t| t.title == from).unwrap();
    let patch = sunrise_domain::TaskPatch {
        title: Some(to.into()),
        ..Default::default()
    };
    let rename = Command::UpdateTask { id: task.id, patch };
    core.submit(rename).await.unwrap();
    let ops = unsent(core, INBOX);
    acknowledged(core);
    ops
}

/// A vault file and the relay are put back by hand from backups of one moment, so
/// the device signs places it had used (#1656). The others hold other ops there and
/// drop what it writes, and the relay does not vouch for what their record says of
/// its places. Each edit reaches the others with the repair of the pin all the same,
/// while the device still signs used places and after that, and what the vault had
/// lost comes back to it.
#[tokio::test]
async fn a_vault_put_back_with_its_relay_loses_no_edit() {
    let mut account = of_three().await;
    let (one, two) = (
        Arc::clone(&account.devices[0]),
        Arc::clone(&account.devices[1]),
    );
    told(&account.devices[2], "One", &[&one, &two]).await;
    let (old, _dir) = account.fork(2).await;
    let relay = relay_pinning(None);
    let all: Vec<_> = account.devices.iter().collect();
    relay.lock().heads = Some(Ok([(INBOX, relay_heads(&all))].into()));
    let mut edits = vec!["One".to_owned()];
    for n in 1..=6 {
        edits.push(format!("Lost {n}"));
        told(&account.devices[2], &format!("Lost {n}"), &[&one, &two]).await;
    }
    let all = [&old, &one, &two];
    for n in 1..=9 {
        let title = format!("After {n}");
        told(&old, &title, &[&one, &two]).await;
        let dropped = !titles(&one).await.contains(&title);
        assert!(dropped || n > 1, "the place was used");
        edits.push(title);
        edits.sort();
        days(&account, &all, &relay, 9).await;
        for core in all {
            assert_eq!(titles(core).await, edits, "after edit {n}");
        }
    }
    // A change to what all have had since before.
    let late = renames(&old, "One", "One, by the old").await;
    for to in [&one, &two] {
        read(to, &late).await;
    }
    days(&account, &all, &relay, 9).await;
    for core in all {
        assert!(titles(core).await.contains(&"One, by the old".to_owned()));
    }
    let founder = &account.devices[account.founder];
    assert_eq!(paired_later(&account, founder, &relay).await.len(), 16);
}

/// What `core` says of the Inbox and of what it lacks.
async fn status(core: &Core) -> crate::SyncStatus {
    match core.query(Query::SyncStatus).await.unwrap() {
        QueryResult::SyncStatus(s) => s,
        other => panic!("expected SyncStatus, got {other:?}"),
    }
}

/// The op above the gap reaches one device days after the other, so one goes on
/// past the gap days before the other does. Both end with one chain.
#[tokio::test]
async fn devices_that_pass_a_gap_on_different_days_agree() {
    let account = Account::of(3).await;
    let [one, two, three] = &account.devices[..] else {
        unreachable!()
    };
    let relay = relay_pinning(None);
    told(three, "First", &[one, two]).await;
    leaps(three);
    let above = write(three, "Above").await;
    read(one, &above).await;
    days(&account, &[one, two], &relay, 5).await;
    read(two, &above).await;
    days(&account, &[one, two], &relay, WAIT - 4).await;
    told(two, USE, &[one]).await;
    told(one, USE, &[two]).await;
    days(&account, &[one], &relay, 1).await;
    assert_eq!(one.can_seal(INBOX).unwrap(), None);
    assert!(two.can_seal(INBOX).unwrap().is_some(), "not its day yet");
    waited_out(&account, &[one, two], &relay).await;
    for core in [one, two] {
        assert_eq!(core.can_seal(INBOX).unwrap(), None);
        assert_eq!(edits_of(core).await, ["Above", "First"]);
        let said = status(core).await;
        assert!(said.forked.is_empty(), "{said:?}");
        assert_eq!((said.missing_ops, said.skipped), (0, 1), "{said:?}");
    }
}

/// An op was lost on the way, and its writer is away. The others go on past the
/// hole, and go on saying that something is missing, until the writer is back and
/// sends the op again.
#[tokio::test]
async fn a_hole_that_was_passed_is_shown_until_its_writer_is_back() {
    let account = of_three().await;
    let [one, two, gone] = &account.devices[..] else {
        unreachable!()
    };
    let relay = relay_pinning(None);
    told(gone, "First", &[one, two]).await;
    let lost = write(gone, "Lost on the way").await;
    told(gone, "Above", &[one, two]).await;
    waited_out(&account, &[one, two], &relay).await;
    for core in [one, two] {
        assert_eq!(core.can_seal(INBOX).unwrap(), None);
        assert_eq!(status(core).await.missing_ops, 1);
    }
    let by = &account.devices[account.founder];
    assert_eq!(paired_later(&account, by, &relay).await, ["Above", "First"]);
    let all = ["Above", "First", "Lost on the way"];
    for core in [one, two] {
        read(core, &lost).await;
        assert_eq!(edits_of(core).await, all);
        let said = status(core).await;
        assert_eq!((said.missing_ops, said.skipped), (0, 0));
    }
    days(&account, &[one, two, gone], &relay, 14).await;
    assert_eq!(paired_later(&account, by, &relay).await, all);
    assert_eq!(edits_of(gone).await, all);
}

/// A device's clock is set forward by less than twice the wait, and it goes past no
/// gap. By more it does so too early, and still takes the op from inside the gap that
/// comes after that, shows that there are two histories, and everybody ends with the
/// op.
#[tokio::test]
async fn a_clock_set_forward_costs_no_edit() {
    let account = Account::of(3).await;
    let [one, two, late] = &account.devices[..] else {
        unreachable!()
    };
    told(late, "First", &[one, two]).await;
    let slow = write(late, "Slow").await;
    told(late, "Above", &[one, two]).await;

    account.pass(u64::from(2 * WAIT - 1) * DAY);
    one.compact_op_log().unwrap();
    assert!(
        one.can_seal(INBOX).unwrap().is_some(),
        "nobody else says so"
    );
    account.pass(2 * DAY);
    one.compact_op_log().unwrap();
    assert_eq!(one.can_seal(INBOX).unwrap(), None);

    let all = ["Above", "First", "Slow"];
    for core in [one, two] {
        read(core, &slow).await;
        assert_eq!(edits_of(core).await, all);
    }
    let relay = relay_pinning(None);
    let online = [one, two, late];
    let mut shown = false;
    for _ in 0..14 {
        days(&account, &online, &relay, 1).await;
        shown |= !status(one).await.forked.is_empty();
    }
    assert!(shown, "it has another history of that device than the rest");
    for core in online {
        assert_eq!(edits_of(core).await, all);
        assert_eq!(status(core).await.missing_ops, 0);
    }
    let by = &account.devices[account.founder];
    assert_eq!(paired_later(&account, by, &relay).await, all);
}

/// A device goes past a gap by the record of one that passed it. It knows of the gap
/// after that as well: it says that an op is missing, and takes it when it comes.
#[tokio::test]
async fn a_gap_passed_by_a_record_is_known_of() {
    let account = Account::of(3).await;
    let [one, two, late] = &account.devices[..] else {
        unreachable!()
    };
    told(late, "First", &[one, two]).await;
    let slow = write(late, "Slow").await;
    told(late, "Above", &[one, two]).await;
    let relay = relay_pinning(None);
    relay.lock().heads = Some(Ok([(INBOX, relay_heads(&[late]))].into()));
    days(&account, &[one], &relay, 2 * WAIT + 1).await;
    assert!(two.can_seal(INBOX).unwrap().is_some());
    comes_back(two, &relay).await;
    assert_eq!(two.can_seal(INBOX).unwrap(), None);
    assert_eq!(status(two).await.missing_ops, 1);
    read(two, &slow).await;
    assert_eq!(edits_of(two).await, ["Above", "First", "Slow"]);
    assert_eq!(status(two).await.missing_ops, 0);
}

/// A device signs an op so far up that no record can state its place. The others
/// have the edit, and go on writing records without a wait.
#[tokio::test]
async fn an_op_above_every_place_holds_up_no_record() {
    let account = of_three().await;
    let [one, two, liar] = &account.devices[..] else {
        unreachable!()
    };
    told(liar, "First", &[one, two]).await;
    let floor = "INSERT INTO own_seq_floor (stream_id, seq) VALUES (x'', ?1)
                 ON CONFLICT(stream_id) DO UPDATE SET seq = excluded.seq";
    liar.db()
        .conn()
        .execute(floor, [i64::MAX - (1 << 20)])
        .unwrap();
    told(liar, "Far up", &[one, two]).await;
    for core in [one, two] {
        assert_eq!(edits_of(core).await, ["Far up", "First"]);
        assert_eq!(core.can_seal(INBOX).unwrap(), None);
    }
    let relay = relay_pinning(None);
    days(&account, &[one, two], &relay, 2).await;
    let by = &account.devices[account.founder];
    let later = paired_later(&account, by, &relay).await;
    assert_eq!(later, ["Far up", "First"]);
}
