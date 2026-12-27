//! A file removed on one side of a fork may have been restored on the other
//! (#1595).

use super::*;
use crate::blob_sync::up_pass;
use crate::test_support::BlobRelay;
use sunrise_id::EntityRef;

/// Three devices that all have a removed file, the second with a twin that has
/// it too.
struct Forked {
    account: Account,
    twin: Arc<Core>,
    _dir: tempfile::TempDir,
    task: EntityRef,
}

/// The Inbox ops `core` has not sent, which reach the relay now.
fn sent(core: &Core) -> Vec<Vec<u8>> {
    let ops = unsent(core, INBOX);
    acknowledged(core);
    ops
}

impl Forked {
    async fn new() -> Self {
        let mut account = Account::of(3).await;
        let task = removed_file(&account, 0).await;
        let (twin, dir) = account.fork(1).await;
        for core in account.devices.iter().chain([&twin]) {
            core.pretend_sync_state(SyncState::Live);
        }
        Self {
            account,
            twin,
            _dir: dir,
            task,
        }
    }

    fn device(&self, i: usize) -> &Arc<Core> {
        &self.account.devices[i]
    }

    /// The last device reads the vault-meta ops of the first, and with them every
    /// key it minted.
    async fn key(&self) {
        read(self.device(2), &self.device(0).own_stream_ops(META_STREAM)).await;
    }

    /// An op of the first device under a key the last one has not read.
    async fn unread_key(&self) -> Vec<u8> {
        rotate_inbox_key(self.device(0)).await;
        let sealed = write(self.device(0), "Under another key").await;
        sealed.last().unwrap().clone()
    }

    /// Take from the last device what ops told it of the fork. An op names the
    /// newest one its writer knows of each device, except in an older build. What
    /// is left is what digests and records state.
    fn unname(&self) {
        let db = self.device(2).db();
        db.conn().execute("DELETE FROM fork_evidence", []).unwrap();
    }

    /// The removals the last device tells the relay of in a pass `days` later,
    /// whenever it last did.
    async fn asked(&self, days: u64) -> usize {
        self.account.pass(days * DAY);
        self.device(2)
            .db()
            .conn()
            .execute("UPDATE blob_removals SET asked_at_ms = NULL", [])
            .unwrap();
        let mut relay = BlobRelay::default();
        up_pass(self.device(2), &mut relay).await.unwrap();
        relay.deletes.len()
    }
}

/// Device `on` attaches a file to a new task, and deletes the task; every other
/// device reads both.
async fn removed_file(account: &Account, on: usize) -> EntityRef {
    let core = &account.devices[on];
    let draft = TaskDraft {
        title: "With a file".into(),
        ..Default::default()
    };
    let made = core.submit(Command::CreateTask(draft)).await.unwrap();
    let task = made.entity;
    let name = format!("form {on}.pdf");
    core.attach_file(task, name, "application/pdf".into(), b"hello")
        .await
        .unwrap();
    core.submit(Command::DeleteTask(task)).await.unwrap();
    let ops = sent(core);
    for (i, other) in account.devices.iter().enumerate() {
        if i != on {
            read(other, &ops).await;
        }
    }
    task
}

/// The twin restores the file. The holder has another op at that place, and
/// knows only that there is one. It asks for nothing, for however long, until it
/// has the twin's edits, and then the file is not removed.
#[tokio::test]
async fn a_restore_on_the_other_side_of_a_fork_keeps_the_file() {
    let f = Forked::new().await;
    let holder = f.device(2);
    read(holder, &write(f.device(1), "One side").await).await;
    f.twin.submit(Command::Restore(f.task)).await.unwrap();
    read(holder, &sent(&f.twin)).await;
    assert_eq!(f.asked(0).await, 0);
    assert_eq!(f.asked(31).await, 0);

    let fork = holder.join_fork(&record_of(&f.twin, INBOX)).unwrap();
    assert_eq!(fork.missing, 0);
    assert_eq!(f.asked(31).await, 0);
    let live = holder.query(Query::Inbox).await.unwrap();
    let QueryResult::StreamTasks(live) = live else {
        panic!("not tasks")
    };
    assert!(live.iter().any(|t| t.id == f.task), "restored here too");
}

/// Known from an op or from a digest alone, a fork holds a file back until the
/// other side was joined, and not after: also as the forked device goes on
/// writing, and each of its digests disagrees with this one's chain.
#[tokio::test]
async fn a_joined_fork_holds_no_file_back() {
    for by_digest in [false, true] {
        let f = Forked::new().await;
        let holder = f.device(2);
        read(holder, &write(f.device(1), "One side").await).await;
        read(holder, &write(f.device(1), "And more").await).await;
        let theirs = write(&f.twin, "The other").await;
        if by_digest {
            read(f.device(0), &theirs).await;
            digest(f.device(0), holder).await;
        } else {
            read(holder, &theirs).await;
        }
        assert_eq!(f.asked(31).await, 0, "by digest: {by_digest}");

        // Its record is behind this chain, and the twin goes on past it.
        let behind = record_of(&f.twin, INBOX);
        holder.join_fork(&behind).unwrap();
        assert_eq!(f.asked(1).await, 1, "by digest: {by_digest}");
        write(&f.twin, "Not received").await;
        read(holder, &write(&f.twin, "Received").await).await;
        assert_eq!(f.asked(1).await, 0, "by digest: {by_digest}");

        holder.join_fork(&record_of(&f.twin, INBOX)).unwrap();
        for day in 0..3 {
            assert_eq!(f.asked(1).await, 1, "day {day}, by digest: {by_digest}");
            read(holder, &write(&f.twin, "Received").await).await;
            digest(&f.twin, holder).await;
        }
    }
}

/// A record of the other side that cannot be joined yet says that there is one,
/// which holds the files back until it is joined.
#[tokio::test]
async fn a_fork_known_from_a_record_not_yet_joined_keeps_the_file() {
    let f = Forked::new().await;
    let holder = f.device(2);
    read(holder, &write(f.device(1), "One side").await).await;
    read(f.device(0), &write(&f.twin, "The other").await).await;
    let theirs = record_of(f.device(0), INBOX);
    let theirs = f
        .device(0)
        .retaining_snapshot(&theirs, f.unread_key().await);
    assert_eq!(f.asked(0).await, 1, "no fork is known of");

    assert_eq!(holder.join_fork(&theirs).unwrap().missing, 1);
    f.key().await;
    f.unname();
    assert_eq!(f.asked(31).await, 0, "known of, and not joined");

    assert_eq!(holder.join_fork(&theirs).unwrap().missing, 0);
    assert_eq!(f.asked(1).await, 1, "joined");
}

/// An older record of a device whose digest said more of the other side takes
/// nothing back: joined, it accounts for what it states and no more.
#[tokio::test]
async fn an_older_record_does_not_lower_what_is_known_of_the_other_side() {
    let f = Forked::new().await;
    let holder = f.device(2);
    for title in ["One side", "And more", "And yet more"] {
        read(holder, &write(f.device(1), title).await).await;
    }
    read(f.device(0), &write(&f.twin, "The other").await).await;
    let older = record_of(f.device(0), INBOX);
    read(f.device(0), &write(&f.twin, "Never read here").await).await;
    digest(f.device(0), holder).await;
    f.unname();
    assert_eq!(f.asked(31).await, 0, "known from the digest");

    let older = f.device(0).retaining_snapshot(&older, f.unread_key().await);
    assert_eq!(holder.join_fork(&older).unwrap().missing, 1);
    f.key().await;
    assert_eq!(holder.join_fork(&older).unwrap().missing, 0);
    assert_eq!(f.asked(31).await, 0, "the later op is known of and unread");

    holder.join_fork(&record_of(f.device(0), INBOX)).unwrap();
    assert_eq!(f.asked(1).await, 1, "joined");
}

/// A fork in another stream than the file's says nothing about it.
#[tokio::test]
async fn a_fork_elsewhere_holds_no_file_back() {
    let f = Forked::new().await;
    let holder = f.device(2);
    let elsewhere = |device: [u8; 16]| {
        let db = holder.db();
        db.conn()
            .execute(
                "INSERT INTO fork_evidence VALUES (?1, ?2, 1, 'seq', x'00', x'01', x'02', 0)",
                [&[7u8; 16][..], &device[..]],
            )
            .unwrap();
    };
    elsewhere(f.twin.device_id());
    assert_eq!(f.asked(1).await, 1);
}

/// What a join brought is kept as a disagreement with a device that does not
/// exist. No list of forks, of conflicts or of missing ops takes it for one.
#[tokio::test]
async fn a_joined_fork_names_no_device_that_does_not_exist() {
    let f = Forked::new().await;
    let holder = f.device(2);
    let task = f
        .device(0)
        .submit(Command::CreateTask(TaskDraft {
            title: "Shared".into(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    let shared = sent(f.device(0));
    for core in [f.device(1), holder, &f.twin] {
        read(core, &shared).await;
    }
    let title = |to: &str| Command::UpdateTask {
        id: task,
        patch: sunrise_domain::TaskPatch {
            title: Some(to.into()),
            ..Default::default()
        },
    };
    f.device(0).submit(title("One")).await.unwrap();
    read(holder, &sent(f.device(0))).await;
    read(holder, &write(f.device(1), "One side").await).await;
    f.twin.submit(title("Other")).await.unwrap();
    read(holder, &sent(&f.twin)).await;
    holder.join_fork(&record_of(&f.twin, INBOX)).unwrap();
    f.unname();
    let rows: Vec<Vec<u8>> = {
        let db = holder.db();
        let mut rows = db
            .conn()
            .prepare("SELECT peer_device_id FROM chain_divergence")
            .unwrap();
        let rows = rows.query_map([], |r| r.get(0)).unwrap();
        rows.collect::<Result<_, _>>().unwrap()
    };
    assert_eq!(rows, [vec![0; 16]], "only the note of the join is left");

    let QueryResult::SyncStatus(health) = holder.query(Query::SyncStatus).await.unwrap() else {
        panic!("not a status")
    };
    assert_eq!((health.forked, health.relay_behind), (vec![], vec![]));
    assert_eq!((health.missing_ops, health.skipped), (0, 0));
    assert_eq!(
        holder.chain_integrity().unwrap(),
        crate::ChainIntegrity::default()
    );
    let known = crate::engine::Engine::known_forks(&holder.db(), &INBOX).unwrap();
    assert!(known.is_empty(), "{known:?}");

    let conflicts = holder.query(Query::Conflicts {
        entity: None,
        include_quiet: true,
    });
    let QueryResult::Conflicts(conflicts) = conflicts.await.unwrap() else {
        panic!("not conflicts")
    };
    let title = conflicts.iter().find(|c| c.field == "title");
    let title = title.expect("both sides changed the title");
    let mut writers: Vec<_> = [&title.winner]
        .into_iter()
        .chain(&title.losers)
        .map(|write| write.device)
        .collect();
    writers.sort_unstable();
    let mut devices = [f.device(0).device_id(), f.device(1).device_id()];
    devices.sort_unstable();
    assert_eq!(writers, devices);
}
