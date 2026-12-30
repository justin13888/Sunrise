//! What a device that was away has from inside the gaps of another's log, and when a
//! gap is due.

use super::*;

/// Four devices: the one whose log has the gaps, one that is away, and two more. The
/// away one is not the compactor.
struct Away {
    account: Account,
    relay: Relay,
    writer: usize,
    late: usize,
    here: [usize; 2],
}

impl Away {
    async fn new(late: usize) -> Self {
        let it = Self {
            account: Account::of(4).await,
            relay: relay_pinning(None),
            writer: if late == 3 { 2 } else { 3 },
            late,
            here: if late == 1 { [0, 2] } else { [0, 1] },
        };
        let [one, two] = it.here();
        told(it.writer(), "First", &[one, two, it.late()]).await;
        told(one, "Of another", &[it.writer(), two, it.late()]).await;
        it
    }

    fn writer(&self) -> &Arc<Core> {
        &self.account.devices[self.writer]
    }

    fn late(&self) -> &Arc<Core> {
        &self.account.devices[self.late]
    }

    fn here(&self) -> [&Arc<Core>; 2] {
        self.here.map(|d| &self.account.devices[d])
    }

    /// Only the late device has `ops`. Then its log leaps, the two that are here get the
    /// op above, and the wait is over for them.
    async fn lost_but_for_the_late(&self, ops: &[Vec<u8>], above: &str) {
        read(self.late(), ops).await;
        leaps(self.writer());
        told(self.writer(), above, &self.here()).await;
        let heads = relay_heads(&[self.writer()]);
        if let Ok(all) = self
            .relay
            .lock()
            .heads
            .get_or_insert_with(|| Ok(HashMap::new()))
        {
            all.entry(INBOX).or_default().extend(heads);
        }
        waited_out(&self.account, &self.here(), &self.relay).await;
    }

    /// The late one is back for two weeks, and all have `edits`.
    async fn all_end_with(&self, edits: &[&str]) {
        comes_back(self.late(), &self.relay).await;
        let [one, two] = self.here();
        let all = [one, two, self.late()];
        days(&self.account, &all, &self.relay, 14).await;
        for core in all {
            assert_eq!(edits_of(core).await, edits, "late is {}", self.late);
        }
    }
}

/// The device that was away has a second edit of the same log from inside a later gap,
/// and it changes what all have. The others get it as they got the first.
#[tokio::test]
async fn a_second_late_edit_of_one_log_reaches_everybody_too() {
    for late in [1, 2, 3] {
        let it = Away::new(late).await;
        let lost = write(it.writer(), "Lost").await;
        it.lost_but_for_the_late(&lost, "Above").await;
        it.all_end_with(&["Above", "First", "Lost", "Of another"])
            .await;
        let lost = renames(it.writer(), "First", "First, changed").await;
        it.lost_but_for_the_late(&lost, "Above again").await;
        let edits = [
            "Above",
            "Above again",
            "First, changed",
            "Lost",
            "Of another",
        ];
        it.all_end_with(&edits).await;
    }
}

/// The device that was away has just added as often as it may at once, for a build that
/// drops what it adds. Its next late edit waits for a week at most and is not lost.
#[tokio::test]
async fn a_late_edit_spreads_after_many_repairs() {
    let it = Away::new(2).await;
    let lost = write(it.writer(), "Lost").await;
    it.lost_but_for_the_late(&lost, "Above").await;
    it.all_end_with(&["Above", "First", "Lost", "Of another"])
        .await;
    let lost = renames(it.writer(), "First", "First, changed").await;
    it.lost_but_for_the_late(&lost, "Above again").await;
    for _ in 0..12 {
        it.late().note_fork_added(INBOX, &BTreeSet::new(), true);
    }
    comes_back(it.late(), &it.relay).await;
    let [one, two] = it.here();
    let all = [one, two, it.late()];
    days(&it.account, &all, &it.relay, 5).await;
    let changed = |titles: Vec<String>| titles.iter().any(|t| t == "First, changed");
    assert!(!changed(edits_of(one).await), "no repair is left to make");
    let edits = [
        "Above",
        "Above again",
        "First, changed",
        "Lost",
        "Of another",
    ];
    it.all_end_with(&edits).await;
}

/// The late device has read what the others hold. So nothing of the stream, such as the
/// removal of a file, waits for the other history once they say that they have one.
#[tokio::test]
async fn a_fork_whose_other_side_was_read_holds_nothing_up() {
    let it = Away::new(2).await;
    let lost = write(it.writer(), "Lost").await;
    it.lost_but_for_the_late(&lost, "Above").await;
    comes_back(it.late(), &it.relay).await;
    let [one, _] = it.here();
    told(one, USE, &[it.late()]).await;
    digest(one, it.late()).await;
    let count = |of: &str| -> i64 {
        let sql = format!("SELECT count(*) FROM ({of})");
        let db = it.late().db();
        db.conn().query_row(&sql, [], |r| r.get(0)).unwrap()
    };
    assert_eq!(
        count("SELECT 1 FROM chain_divergence"),
        2,
        "the other's word and what was read"
    );
    assert_eq!(count(crate::engine::UNJOINED_STREAMS), 0);
}

/// The device is away for more than a year. The others have forgotten it and folded their
/// logs, and what it has reaches them all the same.
#[tokio::test]
async fn an_edit_from_inside_a_gap_survives_an_absence_of_400_days() {
    let it = Away::new(2).await;
    let lost = renames(it.writer(), "First", "First, changed").await;
    let more = write(it.writer(), "Lost").await;
    it.lost_but_for_the_late(&[lost, more].concat(), "Above")
        .await;
    for _ in 0..12 {
        it.account.pass(30 * DAY);
        waited_day(&it).await;
    }
    it.all_end_with(&["Above", "First, changed", "Lost", "Of another"])
        .await;
}

/// The two that are here write something, and a day passes.
async fn waited_day(it: &Away) {
    let [one, two] = it.here();
    told(one, USE, &[two]).await;
    told(two, USE, &[one]).await;
    days(&it.account, &[one, two], &it.relay, 1).await;
}

/// What is no item of the stream is in a record as the op itself. A record without it
/// lacks it as well, and it gets there.
#[tokio::test]
async fn an_op_that_is_no_item_is_added_to_the_pin_from_inside_a_gap() {
    let it = Away::new(2).await;
    let QueryResult::StreamTasks(tasks) = it.writer().query(Query::Inbox).await.unwrap() else {
        panic!("not tasks")
    };
    let focus = Command::StartFocus(crate::commands::FocusStartDraft {
        task_id: tasks[0].id,
        kind: sunrise_domain::FocusKind::Work,
        length: sunrise_domain::SessionLength::OnePomodoro,
        energy: None,
    });
    it.writer().submit(focus).await.unwrap();
    let lost = unsent(it.writer(), INBOX);
    acknowledged(it.writer());
    assert!(!lost.is_empty());
    it.lost_but_for_the_late(&lost, "Above").await;
    it.all_end_with(&["Above", "First", "Of another"]).await;
    let dir = tempfile::tempdir().unwrap();
    let by = &it.account.devices[it.account.founder];
    let new = joins(&it.account, by, &it.relay, dir.path()).await;
    let sessions: i64 = new
        .db()
        .conn()
        .query_row("SELECT count(*) FROM focus_sessions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(sessions, 1);
}

/// A build that adds nothing puts its record back each day, and the relay does not vouch
/// for the place it states: that of a vault that was put back by hand, which signs a place
/// it had used. The device adds its edit eight times, and then once a week.
#[tokio::test]
async fn a_record_that_goes_on_lacking_an_edit_is_answered_once_a_week() {
    let mut account = of_three().await;
    let (one, two) = (
        Arc::clone(&account.devices[0]),
        Arc::clone(&account.devices[1]),
    );
    told(&account.devices[2], "One", &[&one, &two]).await;
    let (old, _dir) = account.fork(2).await;
    let relay = relay_pinning(None);
    for n in 1..=3 {
        told(&account.devices[2], &format!("Lost {n}"), &[&one, &two]).await;
    }
    renames(&old, "One", "One, by the old").await;
    let mut session = publisher(&old, &relay);
    let mut added = Vec::new();
    for day in 0..40 {
        account.pass(DAY);
        told(&one, USE, &[&two, &old]).await;
        digest(&one, &old).await;
        old.compact_op_log().unwrap();
        relay.lock().pinned = Some(record_of(&one, INBOX));
        let heads = relay_heads(&[&old, &one, &two]);
        relay.lock().heads = Some(Ok([(INBOX, heads)].into()));
        session.tick(MetaRead::Whole).await;
        session.tick(MetaRead::Whole).await;
        // The digest says that there is more, so the session reads the pin.
        comes_back(&old, &relay).await;
        added.extend(std::iter::repeat_n(day, session.asked().2));
    }
    assert_eq!(added, [1, 2, 3, 4, 5, 6, 7, 8, 9, 15, 22, 29, 36]);
}

/// An op of the gap is here and waits for a key, so the gap is not passed.
#[tokio::test]
async fn a_gap_with_an_op_that_waits_for_a_key_is_not_passed() {
    let account = Account::of(3).await;
    let [one, two, writer] = &account.devices[..] else {
        unreachable!()
    };
    told(writer, "First", &[one, two]).await;
    let sealed = write(writer, "Sealed").await;
    told(writer, "Above", &[one, two]).await;
    account.pass(u64::from(2 * WAIT + 1) * DAY);
    let env = sunrise_crypto::decode_envelope(&sealed[0]).unwrap();
    let waits = "INSERT INTO deferred_ops (op_id, stream_id, epoch, envelope, received_at_ms)
                 VALUES (x'01', ?1, 99, ?2, ?3)";
    let now_ms = i64::try_from(account.clock.now_ms()).unwrap();
    one.db()
        .conn()
        .execute(
            waits,
            rusqlite::params![&env.stream_id[..], &sealed[0], now_ms],
        )
        .unwrap();
    for core in [one, two] {
        core.compact_op_log().unwrap();
    }
    assert!(one.can_seal(INBOX).unwrap().is_some());
    assert_eq!(two.can_seal(INBOX).unwrap(), None);
    one.db()
        .conn()
        .execute("DELETE FROM deferred_ops", [])
        .unwrap();
    one.compact_op_log().unwrap();
    assert_eq!(one.can_seal(INBOX).unwrap(), None);
}

/// The op above the gap came while the clock was a hundred days ahead. The wait counts
/// from when the clock is right again. A clock that is far behind for a while does not
/// make it shorter.
#[tokio::test]
async fn a_clock_that_was_wrong_when_an_op_came_does_not_move_the_wait() {
    let account = Account::of(3).await;
    let [one, two, writer] = &account.devices[..] else {
        unreachable!()
    };
    told(writer, "First", &[one]).await;
    write(writer, "Lost").await;
    let above = write(writer, "Above").await;
    let now_ms = account.clock.now_ms();
    account.pass(100 * DAY);
    read(one, &above).await;
    account.clock.set(now_ms);
    one.compact_op_log().unwrap();
    account.clock.set(now_ms - 300 * DAY);
    one.compact_op_log().unwrap();
    for (day, passed) in [
        (1, false),
        (u64::from(WAIT) - 1, false),
        (WAIT.into(), true),
    ] {
        account.clock.set(now_ms + day * DAY);
        told(two, USE, &[one]).await;
        one.compact_op_log().unwrap();
        assert_eq!(one.can_seal(INBOX).unwrap().is_none(), passed, "day {day}");
    }
}
