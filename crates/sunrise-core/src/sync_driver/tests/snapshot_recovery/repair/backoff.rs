//! What a repair that cannot end costs: records sealed, and requests.

use super::*;
use tracing_subscriber::layer::SubscriberExt as _;

/// How many records `f` sealed.
fn seals(log: &EventLog) -> usize {
    let events = std::mem::take(&mut *log.0.lock());
    let sealed = |e: &&LoggedEvent| e.ev.as_deref() == Some("core.snapshot.written");
    events.iter().filter(sealed).count()
}

/// #1538: with an op of its own the relay lacks, a repair can publish nothing.
/// It seals nothing and asks nothing until the relay has the op, however many
/// ticks pass, and goes on at the next one.
#[tokio::test]
async fn a_repair_that_waits_for_an_unsent_op_seals_and_asks_nothing() {
    let account = Account::of(2).await;
    let holder = &account.devices[1];
    write(holder, "Lacking").await;
    let relay = relay_lacking(&account).await;
    account.pass(8 * DAY);
    let draft = TaskDraft {
        title: "Not sent".into(),
        ..Default::default()
    };
    holder.submit(Command::CreateTask(draft)).await.unwrap();
    let log = EventLog::default();
    let subscriber = tracing_subscriber::registry().with(log.clone());
    let _guard = tracing::subscriber::set_default(subscriber);
    let mut it = publisher(holder, &relay);
    for _ in 0..20 {
        account.pass(30_000);
        it.tick(MetaRead::Whole).await;
    }
    assert_eq!((seals(&log), it.asked()), (0, (0, 0, 0)));
    acknowledged(holder);
    it.tick(MetaRead::Whole).await;
    assert_eq!((seals(&log), it.asked().2), (1, 1));
}

/// #1538: a relay that refuses every upload is tried again after longer and
/// longer, up to a day apart, and a restart does not start that over. Once it
/// takes one, the repair ends.
#[tokio::test]
async fn a_repair_the_relay_refuses_backs_off_across_restarts() {
    let mut account = Account::of(2).await;
    write(&account.devices[1], "Lacking").await;
    let relay = relay_lacking(&account).await;
    relay.lock().refuses = true;
    account.pass(8 * DAY);
    let log = EventLog::default();
    let subscriber = tracing_subscriber::registry().with(log.clone());
    let _guard = tracing::subscriber::set_default(subscriber);
    let mut spent = Vec::new();
    for day in 0..4 {
        let (mut sealed, mut uploads) = (0, 0);
        // A tick every five minutes, and a restart every two hours.
        for tick in 0..288 {
            if tick % 24 == 0 {
                account.restart(1).await;
            }
            let mut it = publisher(&account.devices[1], &relay);
            it.tick(MetaRead::Whole).await;
            uploads += it.asked().2;
            sealed += seals(&log);
            account.pass(5 * 60_000);
        }
        assert_eq!(sealed, uploads, "day {day}");
        spent.push(uploads);
    }
    assert_eq!(spent, [9, 1, 1, 1]);
    relay.lock().refuses = false;
    account.pass(DAY);
    let mut it = publisher(&account.devices[1], &relay);
    for _ in 0..20 {
        it.tick(MetaRead::Whole).await;
        account.pass(DAY);
    }
    assert_eq!((seals(&log), it.asked().2), (1, 1));
}

/// #1538: the same holds where the relay cannot even be asked for its pin, and
/// a clock put back does not stop the repair for longer than a day.
#[tokio::test]
async fn a_relay_that_does_not_answer_is_asked_less_and_less() {
    let account = Account::of(2).await;
    let holder = &account.devices[1];
    write(holder, "Lacking").await;
    let relay = relay_lacking(&account).await;
    relay.lock().fails_after = Some(0);
    account.pass(20 * DAY);
    let mut it = publisher(holder, &relay);
    for _ in 0..2_880 {
        it.tick(MetaRead::Whole).await;
        account.pass(30_000);
    }
    let (asks, fetches, uploads) = it.asked();
    assert_eq!((asks, fetches, uploads), (9, 0, 0), "in a day");
    relay.lock().fails_after = None;
    account.clock.set(account.clock.now_ms() - 5 * DAY);
    it.tick(MetaRead::Whole).await;
    assert_eq!(it.asked().2, 1);
}

/// #1490: attachments are uploaded beside the session, out of the byte budget
/// the relay gives this device for records too. A chunk refused for that is sent
/// again once the relay takes it, and is no failure to wait minutes, and then
/// up to a day, for.
#[tokio::test(start_paused = true)]
async fn a_repair_a_running_transfer_leaves_no_budget_for_goes_on_at_once() {
    let account = Account::of(2).await;
    let holder = &account.devices[1];
    write(holder, "Lacking").await;
    let relay = relay_lacking(&account).await;
    account.pass(8 * DAY);
    relay.lock().limited = vec![Duration::from_secs(1)];
    let mut it = publisher(holder, &relay);
    it.tick(MetaRead::Whole).await;
    assert!(relay.lock().limited.is_empty(), "the relay refused a chunk");
    assert_covers(it.pinned().as_ref(), &[&record_of(holder, INBOX)]);
}

/// #1594: the session sends and reads nothing while it publishes, so what it
/// waits for the relay's rate limit is a minute for the pass and not for each
/// record in it.
#[tokio::test(start_paused = true)]
async fn the_records_of_one_pass_share_a_minute_of_waiting() {
    let account = Account::of(2).await;
    let compactor = &account.devices[0];
    write(compactor, "Its own").await;
    acknowledged(compactor);
    for stream in [INBOX, META_STREAM] {
        record_of(compactor, stream);
    }
    assert_eq!(compactor.snapshots_to_publish().unwrap().len(), 2);
    let relay = relay_pinning(None);
    relay.lock().limited = vec![Duration::from_secs(40); 9];
    let mut it = publisher(compactor, &relay);
    let began = tokio::time::Instant::now();
    it.tick(MetaRead::Whole).await;
    assert_eq!(relay.lock().uploads.len(), 2, "both were tried");
    assert_eq!(began.elapsed().as_secs(), 40);
}
