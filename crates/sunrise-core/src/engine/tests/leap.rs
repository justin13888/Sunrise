//! A device that skipped ahead after a restore (ADR-0079) does not make its
//! peers fetch the ops above the gap for ever (ADR-0086 §4).

use super::*;
use crate::engine::restored::UNREADABLE_LEAP;
use sunrise_domain::INBOX_STREAM_BYTES;

const INBOX: [u8; 16] = INBOX_STREAM_BYTES;

struct Leapt {
    writer: Engine,
    writer_db: Db,
    peer: Engine,
    peer_db: Db,
    /// The writer's ops: two below the leap and two above it.
    envs: Vec<Vec<u8>>,
}

impl Leapt {
    /// The peer, on the account of the writer, holds nothing of it yet.
    fn new() -> Self {
        let clock = || Arc::new(FakeClock(PLMutex::new(T0)));
        let writer = engine_seeded(ROOT, [1; 32], clock());
        let peer = engine_seeded(ROOT, [2; 32], clock());
        let mut peer_db = db_root(ROOT);
        trust(&peer, &mut peer_db, &writer);
        let mut it = Self {
            envs: Vec::new(),
            writer,
            writer_db: db_root(ROOT),
            peer,
            peer_db,
        };
        it.write("one");
        it.write("two");
        // What an open does after a restore that cannot read what it replaced,
        // where the copy ended at `seq` 1 and so did not know of the second op.
        it.writer_db
            .conn()
            .execute(
                "INSERT INTO own_seq_floor (stream_id, seq) VALUES (x'', ?1)",
                [i64::try_from(1 + UNREADABLE_LEAP).unwrap()],
            )
            .unwrap();
        it.write("three");
        it.write("four");
        it
    }

    fn write(&mut self, title: &str) {
        let draft = TaskDraft {
            title: title.into(),
            ..Default::default()
        };
        let done = self
            .writer
            .apply(&mut self.writer_db, Command::CreateTask(draft))
            .unwrap();
        self.envs.push(env_bytes(&self.writer_db, &done.op_id));
    }

    fn receive(&mut self, ops: impl IntoIterator<Item = usize>) {
        for i in ops {
            self.peer
                .apply_remote(&mut self.peer_db, &self.envs[i])
                .unwrap();
        }
    }

    /// Where the peer asks the relay to start for the writer.
    fn asks_from(&self) -> u64 {
        let cursors = Engine::subscribe_cursors(&self.peer_db, &INBOX, None).unwrap();
        let me = self.writer.keychain.device_id();
        cursors.iter().find(|c| c.0 == me).map_or(0, |c| c.1)
    }

    fn skipped(&self) -> u64 {
        self.peer.chain_integrity(&self.peer_db).unwrap().skipped
    }
}

/// The end of the run above the leap, which the prefix does not reach.
#[test]
fn a_subscribe_starts_above_a_leap() {
    let mut it = Leapt::new();
    let top = 1 + UNREADABLE_LEAP;
    it.receive([0, 1]);
    assert_eq!((it.asks_from(), it.skipped()), (2, 0));
    it.receive([2]);
    assert_eq!((it.asks_from(), it.skipped()), (top + 1, 1));
    it.receive([3]);
    assert_eq!((it.asks_from(), it.skipped()), (top + 2, 1));
    let writer = it.writer.keychain.device_id();
    assert_eq!(cursor_for(&it.peer_db, &INBOX, &writer), 2);
    // The writer was not sent what it wrote above the leap, so that says nothing
    // of what the relay has below it. It asks once.
    let asks = |unasked| Engine::subscribe_cursors(&it.writer_db, &INBOX, unasked).unwrap();
    assert_eq!(asks(Some(writer)), [(writer, 2)]);
    assert_eq!(asks(None), [(writer, top + 2)]);
}

/// A gap that is not a leap still holds the cursor back.
#[test]
fn a_hole_is_no_leap() {
    let mut it = Leapt::new();
    // The op above the leap is not here, and the one that is names it.
    it.receive([0, 1, 3]);
    assert_eq!((it.asks_from(), it.skipped()), (2, 0));
    // Nor is one below it: something else has to say that it is missing.
    let mut it = Leapt::new();
    it.receive([1, 2]);
    assert_eq!((it.asks_from(), it.skipped()), (0, 0));
}

/// Another device's digest names an op below the leap, so the relay is asked for
/// it, until it is here.
#[test]
fn a_leap_with_an_op_missing_below_it_is_asked_for_again() {
    let mut it = Leapt::new();
    it.receive([0, 2]);
    let above = it.asks_from();
    assert!(above > UNREADABLE_LEAP);
    let writer = it.writer.keychain.device_id();
    it.peer_db
        .conn()
        .execute(
            "INSERT INTO chain_claims (stream_id, device_id, claimed_by, seq, root)
             VALUES (?1, ?2, x'09', 2, x'00')",
            params![&INBOX[..], &writer[..]],
        )
        .unwrap();
    assert_eq!((it.asks_from(), it.skipped()), (1, 0));
    it.receive([1]);
    assert_eq!((it.asks_from(), it.skipped()), (above, 1));
}
