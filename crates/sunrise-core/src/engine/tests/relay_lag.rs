//! What a relay's heads say it lost (ADR-0086).

use super::*;
use std::collections::HashMap;
use sunrise_domain::INBOX_STREAM_BYTES;
use sunrise_storage::Outbox;

const INBOX: [u8; 16] = INBOX_STREAM_BYTES;

fn acknowledge(db: &mut Db) {
    db.with_tx(|tx| tx.execute("UPDATE outbox SET acked_at_ms = 1", []))
        .unwrap();
}

fn waiting(db: &Db) -> usize {
    Outbox::list_unacked(db).unwrap().len()
}

fn task(e: &Engine, db: &mut Db) -> Vec<u8> {
    let draft = TaskDraft {
        title: "t".into(),
        ..Default::default()
    };
    let done = e.apply(db, Command::CreateTask(draft)).unwrap();
    env_bytes(db, &done.op_id)
}

/// This device's own ops above the relay's head are queued again, those it had
/// not sent yet are not counted, and a relay that has them all changes nothing.
#[test]
fn own_ops_above_the_head_are_queued_again() {
    let e = engine_seeded(ROOT, [1; 32], Arc::new(FakeClock(PLMutex::new(T0))));
    let mut db = db_root(ROOT);
    let me = e.keychain.device_id();
    for _ in 0..3 {
        task(&e, &mut db);
    }
    acknowledge(&mut db);
    task(&e, &mut db);
    let mut lag = |seq| {
        let heads = HashMap::from([(me, seq)]);
        let lag = e.relay_lag(&mut db, &INBOX, &heads).unwrap();
        assert!(lag.lost.is_empty(), "every op of its own is in the log");
        (lag.requeued, waiting(&db))
    };
    assert_eq!(lag(3), (0, 1), "the relay has what it acknowledged");
    assert_eq!(lag(9), (0, 1), "and more");
    assert_eq!(lag(1), (2, 3), "two of the three are gone");
    assert_eq!(lag(1), (0, 3), "and wait already");
    acknowledge(&mut db);
    let lag = e.relay_lag(&mut db, &INBOX, &HashMap::new()).unwrap();
    assert_eq!((lag.requeued, waiting(&db)), (4, 4), "a relay with nothing");
}

/// Another device's ops are not this one's to send: they are named, for a
/// snapshot record to carry, also those above a gap. So is this device's own
/// chain where it was folded away.
#[test]
fn what_only_a_record_can_bring_back_is_named() {
    let clock = || Arc::new(FakeClock(PLMutex::new(T0)));
    let (ea, eb) = (
        engine_seeded(ROOT, [1; 32], clock()),
        engine_seeded(ROOT, [2; 32], clock()),
    );
    let (mut dba, mut dbb) = (db_root(ROOT), db_root(ROOT));
    trust(&eb, &mut dbb, &ea);
    let (a, b) = (ea.keychain.device_id(), eb.keychain.device_id());
    let ops: Vec<_> = (0..4).map(|_| task(&ea, &mut dba)).collect();
    for op in [&ops[0], &ops[1], &ops[3]] {
        eb.apply_remote(&mut dbb, op).unwrap();
    }
    let lost = |db: &mut Db, heads: &[([u8; 16], u64)]| {
        let heads = heads.iter().copied().collect();
        let lag = eb.relay_lag(db, &INBOX, &heads).unwrap();
        assert_eq!(lag.requeued, 0);
        lag.lost.into_iter().collect::<Vec<_>>()
    };
    assert_eq!(lost(&mut dbb, &[(a, 4)]), []);
    assert_eq!(lost(&mut dbb, &[(a, 1)]), [(a, 4)]);
    assert_eq!(lost(&mut dbb, &[]), [(a, 4)]);
    dbb.conn()
        .execute(
            "INSERT INTO compaction_floor
               (stream_id, device_id, seq, op_hash, root, hlc_ms, hlc_logical)
             VALUES (?1, ?2, 7, zeroblob(32), zeroblob(32), 0, 0)",
            params![&INBOX[..], &b[..]],
        )
        .unwrap();
    assert_eq!(lost(&mut dbb, &[(a, 4), (b, 7)]), []);
    assert_eq!(lost(&mut dbb, &[(a, 4), (b, 6)]), [(b, 7)]);
}
