//! The whole retention scheme under random use: three devices that come and
//! go, one relay, and files that are deleted, restored and deleted again.
//!
//! What must hold is stated against an *onlooker*, a replica that is handed
//! every op the moment it is made, sent or not. Until it has seen one removal
//! of a file stand for 30 days, somebody has to hold the file, whatever the
//! devices and the relay each believe. A restore later than that may come too
//! late, and saves the file from the moment the relay hears of it. Once
//! everybody has been online for long enough at the end, every removed file is
//! gone from everywhere, and every other one opens on every device, or is said
//! to be erased on every one.
//!
//! A session can end between any two messages, in either direction: a request
//! the relay never saw, or an answer the device never did. What the device said
//! until then stands, and what it had still to say waits for its next session,
//! which may be weeks away. [`World::session`] takes the message to be cut off
//! at, [`a_restore_survives_a_session_cut_anywhere`] tries every one of them,
//! and the random runs cut a good part of their sessions. Another device's whole
//! session can also fall between two messages of one.
//!
//! The relay here is a model of the one in `sunrise-server`, whose own rules
//! `store::conformance::removals` holds to the same contract over SQL.
//!
//! `SUNRISE_FUZZ_SEED` sets the first seed, and
//! `SUNRISE_REMOVAL_SIMULATIONS` how many follow it. With the latter set, the
//! two cuts of [`a_restore_survives_a_session_cut_anywhere`] are tried in every
//! combination.

use super::*;
use crate::core::CoreError;
use crate::engine::EngineError;
use crate::test_support::reopen_stepped;
use std::collections::{BTreeMap, HashMap, HashSet};
use sunrise_crypto::keys::VaultRootKey;
use sunrise_sync::{BlobChunk, BlobCommit};

const HOUR: u64 = 60 * 60 * 1_000;
const PERIOD: u64 = 30 * DAY;
/// How much later than 30 days a file may go once everybody is online daily:
/// the wait for the devices, for the confirmation and for the relay's pass.
const SLACK: u64 = 2 * DAY;
const DEVICES: usize = 3;

/// SplitMix64: a stream of choices a seed fixes.
struct Choices(u64);

impl Choices {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n as u64).unwrap()
    }
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

struct Mark {
    by: RemovingOp,
    since: u64,
    confirmed_at: Option<u64>,
}

impl Mark {
    fn settled(&self, now: u64) -> bool {
        self.confirmed_at.is_some_and(|at| at + HOUR <= now)
    }
}

/// What a device last declared to have applied, and when.
#[derive(Default)]
struct Declared {
    at: Option<u64>,
    /// Up to when it has said that all it restored is known here.
    told: u64,
    applied: HashMap<([u8; 16], [u8; 16]), u64>,
}

/// The relay: its blobs through a [`BlobRelay`], its ops in the order they
/// came, and its own judgement of what may go.
struct ModelRelay {
    now: u64,
    blobs: BlobRelay,
    log: Vec<Vec<u8>>,
    marks: BTreeMap<[u8; 16], Mark>,
    /// When each blob was last restored, or uploaded again.
    restored: BTreeMap<[u8; 16], u64>,
    declared: Vec<Declared>,
    /// The device whose request is being answered.
    caller: usize,
    /// How many more messages the caller's link carries, where it breaks.
    left: Option<usize>,
    /// How many it has carried, or tried to.
    messages: usize,
}

impl ModelRelay {
    /// One message, in either direction. From the one that is lost on, the link
    /// is down.
    fn message(&mut self) -> Result<(), TransportError> {
        self.messages += 1;
        match &mut self.left {
            None => Ok(()),
            Some(0) => Err(dropped()),
            Some(n) => {
                *n -= 1;
                Ok(())
            }
        }
    }

    fn outstanding(&self, mark: &Mark) -> bool {
        let end = mark.since + PERIOD;
        self.declared.iter().enumerate().any(|(who, d)| {
            who != self.caller
                && d.at.is_some_and(|at| {
                    at + 2 * PERIOD >= self.now
                        && (d.told < end
                            || d.applied
                                .get(&(mark.by.stream_id, mark.by.device_id))
                                .is_none_or(|seq| *seq < mark.by.seq))
                })
        })
    }

    fn maintain(&mut self) {
        for (blob, _) in self.marks.iter().filter(|(_, m)| m.settled(self.now)) {
            self.blobs.blobs.remove(blob);
            self.blobs.collected.insert(*blob);
        }
    }
}

#[async_trait::async_trait]
impl Transport for ModelRelay {
    async fn send_frame(&mut self, _frame: Vec<u8>) -> Result<(), TransportError> {
        Ok(())
    }
    async fn recv_frame(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        Ok(None)
    }
    async fn close(&mut self) -> Result<(), TransportError> {
        Ok(())
    }
    async fn blob_init(
        &mut self,
        stream_id: &[u8; 16],
        chunk_count: u32,
        size_bytes: u64,
    ) -> Result<String, TransportError> {
        self.message()?;
        let id = self
            .blobs
            .blob_init(stream_id, chunk_count, size_bytes)
            .await?;
        self.message()?;
        Ok(id)
    }
    async fn blob_upload_status(
        &mut self,
        upload_id: &str,
    ) -> Result<Option<Vec<u32>>, TransportError> {
        self.message()?;
        let held = self.blobs.blob_upload_status(upload_id).await?;
        self.message()?;
        Ok(held)
    }
    async fn blob_put_chunk(
        &mut self,
        upload_id: &str,
        chunk_idx: u32,
        bytes: &[u8],
    ) -> Result<(), TransportError> {
        self.message()?;
        self.blobs
            .blob_put_chunk(upload_id, chunk_idx, bytes)
            .await?;
        self.message()
    }
    async fn blob_finalize(
        &mut self,
        upload_id: &str,
        ciphertext_hash: &[u8; 32],
        chunk_hashes: &[[u8; 32]],
    ) -> Result<BlobCommit, TransportError> {
        self.message()?;
        let gone: HashSet<_> = self.blobs.collected.clone();
        let done = self
            .blobs
            .blob_finalize(upload_id, ciphertext_hash, chunk_hashes)
            .await?;
        self.marks.remove(&done.blob_id);
        if gone.contains(&done.blob_id) {
            self.restored.insert(done.blob_id, self.now);
        }
        self.message()?;
        Ok(done)
    }
    async fn blob_fetch_chunk(
        &mut self,
        blob_id: &[u8; 16],
        chunk_idx: u32,
        grant: Option<&[u8; 16]>,
    ) -> Result<BlobChunk, TransportError> {
        self.message()?;
        let chunk = self
            .blobs
            .blob_fetch_chunk(blob_id, chunk_idx, grant)
            .await?;
        self.message()?;
        Ok(chunk)
    }
    async fn blob_delete(
        &mut self,
        blob_id: &[u8; 16],
        removed: &RemovedBlob,
    ) -> Result<BlobRemoval, TransportError> {
        self.message()?;
        let mut since = self.now.saturating_sub(removed.removed_for_ms);
        let mut confirmed_at = None;
        let held = self.marks.remove(blob_id);
        if let Some(held) = held.filter(|m| m.by == removed.removed_by) {
            since = held.since.min(since);
            confirmed_at = held.confirmed_at;
        }
        let mut mark = Mark {
            by: removed.removed_by,
            since: since.max(self.restored.get(blob_id).copied().unwrap_or(0)),
            confirmed_at,
        };
        let over = self.now >= mark.since + PERIOD;
        if over && removed.period_over && !self.outstanding(&mark) {
            mark.confirmed_at.get_or_insert(self.now);
        }
        let period_ends_in_ms = (mark.since + PERIOD).saturating_sub(self.now);
        let collected = self.blobs.collected.contains(blob_id) && mark.settled(self.now);
        self.marks.insert(*blob_id, mark);
        self.message()?;
        Ok(BlobRemoval {
            period_ends_in_ms,
            held: self.blobs.blobs.contains_key(blob_id),
            collected,
        })
    }
    async fn blob_restore(&mut self, blob_id: &[u8; 16]) -> Result<BlobRestored, TransportError> {
        self.message()?;
        self.marks.remove(blob_id);
        self.restored.insert(*blob_id, self.now);
        let said = self.blobs.blob_restore(blob_id).await?;
        self.message()?;
        Ok(said)
    }
    async fn blob_restores_told(&mut self, as_of_ms: Option<u64>) -> Result<u64, TransportError> {
        self.message()?;
        if let Some(as_of_ms) = as_of_ms {
            let told = &mut self.declared[self.caller].told;
            *told = (*told).max(as_of_ms.min(self.now));
        }
        self.message()?;
        Ok(self.now)
    }
}

struct Device {
    dir: tempfile::TempDir,
    running: Option<Arc<Core>>,
    clock: Arc<SteppedClock>,
    /// How far this device has read the relay's log.
    read: usize,
    /// When it is next online.
    back_at: u64,
}

impl Device {
    fn core(&self) -> &Arc<Core> {
        self.running.as_ref().expect("running between launches")
    }

    async fn relaunch(&mut self) {
        // The vault's lock goes with the last handle.
        drop(self.running.take());
        self.running = Some(reopen_stepped(self.dir.path(), &self.clock).await);
    }

    /// The attachments of `file` that are not deleted here, and whether its
    /// task is. `None` if this device has not heard of it.
    fn state(&self, file: &File) -> Option<(Vec<EntityRef>, bool)> {
        let db = self.core().db();
        let gone = |table: &str, of: &EntityRef| {
            db.conn()
                .query_row(
                    &format!("SELECT deleted FROM {table} WHERE id = ?"),
                    params![&of.bytes()[..]],
                    |r| r.get::<_, bool>(0),
                )
                .optional()
                .unwrap()
        };
        gone("attachments", &file.att.id)?;
        let task_gone = gone("tasks", &file.att.parent)?;
        let live = std::iter::once(&file.att.id)
            .chain(&file.again)
            .filter(|id| gone("attachments", id) == Some(false));
        Some((live.copied().collect(), task_gone))
    }

    /// The ops made here that the relay does not have.
    fn unsent(&self) -> Vec<([u8; 16], Vec<u8>)> {
        self.core()
            .sync_outbox_grouped(&std::collections::HashSet::new())
            .unwrap()
            .into_iter()
            .flat_map(|(_, ops)| ops)
            .collect()
    }

    fn has(&self, att: &Attachment) -> bool {
        self.core().attachment_is_local(att).unwrap()
    }
}

/// A file, and what the onlooker has seen of it.
struct File {
    /// The first attachment of it. Undoing a detach attaches it once more.
    att: Attachment,
    again: Vec<EntityRef>,
    /// The op that removed it, while it is removed.
    removed: Option<RemovingOp>,
    /// Every op that has been `removed` since it was last live, and when it
    /// was made. A restore made without knowing of a deletion does not undo
    /// it, so an older one can come out from under a newer.
    since: Vec<(RemovingOp, u64)>,
    /// Whether one removal has stood for its period, and no restore has
    /// reached the relay since.
    may_be_gone: bool,
}

/// Apply `ops`, each after the certificate it is signed under.
async fn take(core: &Core, ops: &[Vec<u8>]) {
    let mut left: Vec<_> = ops.iter().collect();
    while !left.is_empty() {
        let before = left.len();
        let mut later = Vec::new();
        for op in left {
            match core.apply_remote_all(op).await {
                Ok(_) => {}
                Err(CoreError::Engine(EngineError::UnknownDevice)) => later.push(op),
                Err(e) => panic!("{e}"),
            }
        }
        assert!(later.len() < before, "a device nobody certified");
        left = later;
    }
}

struct World {
    choices: Choices,
    now: u64,
    devices: Vec<Device>,
    onlooker: Arc<Core>,
    onlookers_clock: Arc<SteppedClock>,
    _dir: tempfile::TempDir,
    relay: ModelRelay,
    files: Vec<File>,
    /// Whether devices drop their copies of files the relay has, which leaves
    /// the relay's as the only one. None is then away for so long that the
    /// relay stops waiting for it.
    evicting: bool,
    /// Whether sessions of two devices overlap.
    interleaving: bool,
}

impl World {
    async fn new(seed: u64) -> Self {
        let mut choices = Choices(seed);
        let dir = tempfile::tempdir().unwrap();
        let (owner, clock) = open_stepped(dir.path()).await;
        let now = clock.now_ms();
        let mut onlooker = None;
        let mut devices = vec![Device {
            dir,
            running: Some(owner),
            clock,
            read: 0,
            back_at: 0,
        }];
        for n in 0..DEVICES {
            let n = u8::try_from(n).unwrap();
            let payload = devices[0]
                .core()
                .pair_device_in_process(
                    format!("Device {n}"),
                    "ios".into(),
                    [0x71 + n; 32],
                    [0x81 + n; 32],
                )
                .unwrap();
            let dir = tempfile::tempdir().unwrap();
            let clock = Arc::new(SteppedClock::at(now));
            let core = Core::open(
                crate::CoreConfig::with_clock(
                    dir.path().to_path_buf(),
                    "0.1.0+test",
                    clock.clone(),
                    Arc::new(crate::config::SystemRng),
                ),
                crate::unlock::Unlock::DevicePaired {
                    root: VaultRootKey::from_bytes([7u8; 32]),
                    paired: Some(Box::new(payload)),
                },
            )
            .await
            .unwrap();
            if usize::from(n) + 1 == DEVICES {
                onlooker = Some((Arc::new(core), clock, dir));
            } else {
                devices.push(Device {
                    dir,
                    running: Some(Arc::new(core)),
                    clock,
                    read: 0,
                    back_at: 0,
                });
            }
        }
        let (onlooker, onlookers_clock, dir) = onlooker.unwrap();
        let evicting = choices.chance(50);
        let mut world = Self {
            choices,
            now,
            devices,
            onlooker,
            onlookers_clock,
            _dir: dir,
            interleaving: false,
            relay: ModelRelay {
                now,
                blobs: BlobRelay::default(),
                log: Vec::new(),
                marks: BTreeMap::new(),
                restored: BTreeMap::new(),
                declared: (0..DEVICES).map(|_| Declared::default()).collect(),
                caller: 0,
                left: None,
                messages: 0,
            },
            files: Vec::new(),
            evicting,
        };
        for _ in 0..3 {
            for who in 0..DEVICES {
                world.session(who, None).await;
            }
        }
        world
    }

    fn advance(&mut self, ms: u64) {
        self.now += ms;
        self.relay.now = self.now;
        self.onlookers_clock.advance(ms);
        for d in &self.devices {
            d.clock.advance(ms);
        }
    }

    /// Hand the onlooker what `who` has made and not sent.
    async fn watch(&mut self, who: usize) {
        let ops: Vec<_> = self.devices[who]
            .unsent()
            .into_iter()
            .map(|(_, op)| op)
            .collect();
        take(&self.onlooker, &ops).await;
    }

    fn declare(&mut self, who: usize) {
        let declared = &mut self.relay.declared[who];
        declared.at = Some(self.now);
        for entry in self.devices[who].core().sync_subscribe_entries().unwrap() {
            for c in entry.cursors {
                declared
                    .applied
                    .insert((entry.stream_id, c.device_id), c.last_applied_seq);
            }
        }
    }

    /// One session: what the driver does from connecting to being idle, on a
    /// link that carries `cut` messages. Returns how many it needed, or took
    /// until it broke.
    async fn session(&mut self, who: usize, cut: Option<usize>) -> usize {
        self.relay.left = cut;
        self.relay.messages = 0;
        self.relay.caller = who;
        // The whole of it, or as far as the link carries.
        let _ = self.talk(who, false).await;
        self.end(who).await;
        self.relay.left = None;
        self.relay.messages
    }

    async fn end(&mut self, who: usize) {
        self.devices[who]
            .core()
            .pretend_sync_state(SyncState::Disconnected);
        self.watch(who).await;
    }

    /// `Err` where the link broke. `within` is set for a session that falls
    /// between two messages of another, which has none within it.
    async fn talk(&mut self, who: usize, within: bool) -> Result<(), TransportError> {
        let core = self.devices[who].core().clone();
        core.pretend_sync_state(SyncState::CatchingUp);
        self.relay.message()?;
        self.declare(who);
        self.relay.message()?;
        self.read_all(who).await?;
        self.meanwhile(who, within).await;
        self.watch(who).await;
        for (id, op) in self.devices[who].unsent() {
            self.relay.message()?;
            self.relay.log.push(op);
            self.relay.message()?;
            core.sync_mark_acked(&[id]).unwrap();
        }
        self.read_all(who).await?;
        core.pretend_sync_state(SyncState::Live);
        // Its first pass can begin before the resync says what it applied, and
        // before it reads what another device has sent since.
        self.meanwhile(who, within).await;
        let broke = |()| dropped();
        up_pass(&core, &mut self.relay).await.map_err(broke)?;
        self.relay.message()?;
        self.declare(who);
        self.read_all(who).await?;
        up_pass(&core, &mut self.relay).await.map_err(broke)?;
        down_pass(&core, &mut self.relay).await.map_err(broke)?;
        self.relay.message()
    }

    /// Read the log from where this device was, a message an op.
    async fn read_all(&mut self, who: usize) -> Result<(), TransportError> {
        let from = self.devices[who].read;
        let all = self.relay.log.len() - from;
        let n = self.relay.left.map_or(all, |left| left.min(all));
        let core = self.devices[who].core().clone();
        take(&core, &self.relay.log[from..from + n]).await;
        self.devices[who].read += n;
        self.relay.messages += n;
        if let Some(left) = &mut self.relay.left {
            *left -= n;
        }
        if n < all {
            self.relay.messages += 1;
            return Err(dropped());
        }
        Ok(())
    }

    /// What can fall between two messages of one device's session: the relay's
    /// pass, and a whole session of another device, cut off or not.
    async fn meanwhile(&mut self, who: usize, within: bool) {
        self.relay.maintain();
        if within || !self.interleaving || !self.choices.chance(30) {
            return;
        }
        let other = (who + 1 + self.choices.below(DEVICES - 1)) % DEVICES;
        if self.devices[other].back_at > self.now {
            return;
        }
        let mine = self.relay.left.take();
        self.relay.left = self.choices.chance(30).then(|| self.choices.below(30));
        self.relay.caller = other;
        let _ = Box::pin(self.talk(other, true)).await;
        self.end(other).await;
        self.relay.caller = who;
        self.relay.left = mine;
    }

    async fn attach(&mut self, who: usize) {
        let core = &self.devices[who].core();
        let task = a_task(core).await;
        let bytes = format!("file {}", self.files.len());
        let att = core
            .attach_file(
                task,
                "form.pdf".into(),
                "application/pdf".into(),
                bytes.as_bytes(),
            )
            .await
            .unwrap();
        self.files.push(File {
            att,
            again: Vec::new(),
            removed: None,
            since: Vec::new(),
            may_be_gone: false,
        });
    }

    /// Something a person does to one file on one device, online or not.
    async fn touch(&mut self, who: usize, n: usize) {
        let device = &self.devices[who];
        let file = &mut self.files[n];
        let Some((live, task_gone)) = device.state(file) else {
            return;
        };
        let act = match live.first() {
            _ if task_gone => Command::Restore(file.att.parent),
            None => redo_attach(&file.att),
            Some(_) if self.choices.chance(60) => Command::DeleteTask(file.att.parent),
            Some(one) => Command::DetachFile(*one),
        };
        let attaches = matches!(act, Command::AttachFile(_));
        let done = device.core().submit(act).await.unwrap();
        if attaches {
            file.again.push(done.entity);
        }
    }

    /// `who` does one thing to the first file.
    async fn act(&mut self, who: usize, what: impl Fn(&File) -> Command) {
        let act = what(&self.files[0]);
        self.devices[who].core().submit(act).await.unwrap();
        self.watch(who).await;
        self.observe();
    }

    async fn step(&mut self) {
        let hours = 1 + self.choices.below(36) as u64;
        self.advance(hours * HOUR);
        for who in 0..DEVICES {
            if self.files.len() < 4 && self.choices.chance(10) {
                self.attach(who).await;
            }
            if !self.files.is_empty() && self.choices.chance(9) {
                let file = self.choices.below(self.files.len());
                self.touch(who, file).await;
                // Second thoughts, before anything has looked.
                if self.choices.chance(30) {
                    self.watch(who).await;
                    self.observe();
                    self.touch(who, file).await;
                }
            }
            self.watch(who).await;
            if self.devices[who].back_at <= self.now && self.choices.chance(10) {
                self.away(who);
            }
            if self.choices.chance(25) {
                self.launch(who).await;
            }
            if self.devices[who].back_at <= self.now {
                let mut cut = self.choices.chance(35).then(|| self.choices.below(40));
                if self.heard_by(who).is_some_and(|by| by <= self.now) {
                    // Far enough for the relay to hear from it.
                    cut = cut.map(|n| n.max(1));
                }
                self.session(who, cut).await;
                // A link that broke is often one that stays down for a while.
                if cut.is_some() && self.choices.chance(40) {
                    self.away(who);
                }
            }
            if self.evicting && self.choices.chance(20) {
                self.evict(who);
            }
        }
        self.relay.maintain();
        self.check();
    }

    /// `who` is away for a while. Where caches are cleared the relay may hold
    /// the last copy, which it keeps for a device it heard from in the last 60
    /// days, so there no two absences add up to more.
    fn away(&mut self, who: usize) {
        self.devices[who].back_at = self.now + self.choices.below(90) as u64 * DAY;
        if let Some(by) = self.heard_by(who) {
            self.devices[who].back_at = self.devices[who].back_at.min(by);
        }
    }

    /// When the relay has to hear from `who` at the latest.
    fn heard_by(&self, who: usize) -> Option<u64> {
        let at = self.relay.declared[who].at.unwrap_or(self.now);
        self.evicting.then_some(at + 57 * DAY)
    }

    /// Start the app with no session, now and then with a clock that is years
    /// ahead or behind and is put right afterwards.
    async fn launch(&mut self, who: usize) {
        let device = &mut self.devices[who];
        let right = device.clock.now_ms();
        match self.choices.below(4) {
            0 => device.clock.set(right + 3_650 * DAY),
            1 => device.clock.set(right - 3_650 * DAY),
            _ => {}
        }
        device.relaunch().await;
        device.clock.set(right);
    }

    /// Clear the cache of every file the relay has.
    fn evict(&mut self, who: usize) {
        for file in &self.files {
            let relay_id = file.att.relay_blob_id().unwrap();
            let core = &self.devices[who].core();
            if self.relay.blobs.blobs.contains_key(&relay_id)
                && !core.attachment_upload_pending(&file.att).unwrap()
            {
                core.blob_store()
                    .unwrap()
                    .delete_all(&file.att.blob_id)
                    .unwrap();
                core.unindex_missing_blobs().unwrap();
            }
        }
    }

    fn holders(&self, att: &Attachment) -> (bool, Vec<usize>) {
        let relay_id = att.relay_blob_id().unwrap();
        (
            self.relay.blobs.blobs.contains_key(&relay_id),
            (0..DEVICES)
                .filter(|who| self.devices[*who].has(att))
                .collect(),
        )
    }

    /// What the onlooker makes of every file now.
    fn observe(&mut self) {
        for file in &mut self.files {
            let by = removed_blob(self.onlooker.db().conn(), &file.att.blob_id)
                .unwrap()
                .map(|(_, by)| by.expect("an op"));
            file.removed = by.as_ref().map(Stamp::op);
            match by {
                None => file.since.clear(),
                Some(by) if file.since.iter().any(|(op, _)| *op == by.op()) => {}
                Some(by) => {
                    let at = u64::try_from(by.hlc_ms).unwrap();
                    file.since.push((by.op(), at.min(self.now)));
                }
            }
        }
    }

    /// Nothing is gone from everywhere before one removal the onlooker has
    /// seen has stood for the whole period.
    fn check(&mut self) {
        self.observe();
        for n in 0..self.files.len() {
            let (on_relay, holders) = self.holders(&self.files[n].att);
            let file = &mut self.files[n];
            let mark = self.relay.marks.get(&file.att.relay_blob_id().unwrap());
            let stood = |(op, since): &(RemovingOp, u64)| {
                Some(*op) == file.removed && self.now >= since + PERIOD
            };
            if file.since.iter().any(stood) {
                file.may_be_gone = true;
            } else if on_relay && mark.is_none_or(|m| Some(m.by) == file.removed) {
                file.may_be_gone = false;
            }
            assert!(
                on_relay || !holders.is_empty() || file.may_be_gone,
                "file {n} is gone from everywhere, on day {}, removed {:?}",
                self.now / DAY,
                file.since,
            );
        }
    }

    /// Everybody is online every day from here on, and nobody does anything.
    async fn settle(&mut self) {
        self.interleaving = false;
        for _ in 0..(PERIOD + SLACK) / DAY {
            self.advance(DAY);
            for _ in 0..2 {
                for who in 0..DEVICES {
                    self.session(who, None).await;
                }
            }
            self.advance(6 * HOUR);
            for who in 0..DEVICES {
                self.session(who, None).await;
            }
            self.advance(HOUR);
            self.relay.maintain();
            self.check();
        }
        for (n, file) in self.files.iter().enumerate() {
            let (on_relay, holders) = self.holders(&file.att);
            let lost = |d: &Device| d.core().blob_is_lost(&file.att.blob_id).unwrap();
            if file.removed.is_some() {
                assert!(!on_relay && holders.is_empty(), "file {n} is still about");
            } else if on_relay {
                assert_eq!(holders.len(), DEVICES, "file {n} does not open");
                assert!(!self.devices.iter().any(lost), "file {n}");
            } else {
                assert!(file.may_be_gone, "file {n} is not on the relay");
                assert!(holders.is_empty() && self.devices.iter().all(lost));
            }
        }
    }
}

#[tokio::test]
async fn no_file_is_lost_and_every_removed_one_goes() {
    let first = sunrise_test_seed::seed_from_env().unwrap_or(sunrise_test_seed::DEFAULT_FUZZ_SEED);
    let runs = std::env::var("SUNRISE_REMOVAL_SIMULATIONS")
        .map_or(6, |n| n.parse().expect("a number of simulations"));
    for seed in (0..runs).map(|n| first.wrapping_add(n)) {
        sunrise_test_seed::announce("blob-removal", seed);
        let mut world = World::new(seed).await;
        world.interleaving = true;
        for _ in 0..160 {
            world.step().await;
        }
        world.settle().await;
    }
}

/// Two devices let a file go on day 35 while the third, which has no copy of it
/// and restored it offline on day 20, is cut off in its first session back, and
/// again in the next one, five days later. Whichever message each of the two
/// ends at, the file is there for everybody in the end.
#[tokio::test]
async fn a_restore_survives_a_session_cut_anywhere() {
    // Every place for the first cut, and unless asked for more a spread of
    // them for the next.
    let every = std::env::var_os("SUNRISE_REMOVAL_SIMULATIONS").is_some();
    let apart = if every { 1 } else { 7 };
    let (mut cases, mut first) = (0, 0);
    loop {
        let mut second = 0;
        loop {
            let (needed, then_needed) = cut_twice(first, second).await;
            cases += 1;
            if second >= then_needed {
                if first >= needed {
                    assert!(
                        first > 12 && cases > 40,
                        "{cases} cases, of {needed} messages"
                    );
                    return;
                }
                break;
            }
            second += apart;
        }
        first += 1;
    }
}

/// Returns how many messages each of the two sessions took.
async fn cut_twice(first: usize, second: usize) -> (usize, usize) {
    let mut world = World::new(0).await;
    world.attach(0).await;
    for _ in 0..2 {
        for who in 0..DEVICES {
            world.session(who, None).await;
        }
    }
    world.act(0, |f| Command::DeleteTask(f.att.parent)).await;
    for who in [0, 1, 2] {
        world.session(who, None).await;
    }
    world.evict(2);
    world.advance(20 * DAY);
    world.act(2, |f| Command::Restore(f.att.parent)).await;
    world.watch(2).await;
    world.advance(15 * DAY);

    let mut needed = [0; 2];
    for (n, cut) in [first, second].into_iter().enumerate() {
        world.session(0, None).await;
        needed[n] = world.session(2, Some(cut)).await;
        if (first + second) % 2 == 0 {
            world.devices[2].relaunch().await;
        }
        for _ in 0..10 {
            for who in [0, 1] {
                world.session(who, None).await;
            }
            world.advance(6 * HOUR);
            world.relay.maintain();
            world.check();
            world.advance(6 * HOUR);
        }
    }
    world.settle().await;
    let (on_relay, holders) = world.holders(&world.files[0].att);
    assert!(
        on_relay && holders.len() == DEVICES,
        "cut at {first} and {second}: {on_relay}, {holders:?}"
    );
    (needed[0], needed[1])
}
