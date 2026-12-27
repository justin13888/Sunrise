//! The blob upload's error arms (issue #604).

use super::*;

/// A relay whose `PUT` of a chunk answers `refusal`, after an `init` that
/// hands out `up_fresh`. Counts the `init` calls.
struct RefusesChunks {
    refusal: fn() -> TransportError,
    inits: u32,
    puts: u32,
}

#[async_trait]
impl Transport for RefusesChunks {
    async fn send_frame(&mut self, _f: Vec<u8>) -> Result<(), TransportError> {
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
        _stream_id: &[u8; 16],
        _chunk_count: u32,
        _size_bytes: u64,
    ) -> Result<String, TransportError> {
        self.inits += 1;
        Ok("up_fresh".into())
    }
    async fn blob_put_chunk(
        &mut self,
        _upload_id: &str,
        _chunk_idx: u32,
        _bytes: &[u8],
    ) -> Result<(), TransportError> {
        self.puts += 1;
        Err((self.refusal)())
    }
}

/// A vault with one attached file whose upload is queued under the
/// reserved id `up_reserved`.
async fn a_queued_upload(dir: &Path) -> (Arc<Core>, [u8; 16]) {
    let core = open_arc(dir).await;
    let task = core
        .submit(Command::CreateTask(TaskDraft {
            title: "File the return".into(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    let att = core
        .attach_file(
            task,
            "return.pdf".into(),
            "application/pdf".into(),
            b"hello",
        )
        .await
        .unwrap();
    core.record_blob_upload_id(&att.blob_id, "up_reserved")
        .unwrap();
    (core, att.blob_id)
}

/// Let the queued uploads' retry delays pass.
fn make_due(core: &Core) {
    core.db()
        .conn()
        .execute("UPDATE blob_uploads SET last_attempt_ms = 0", [])
        .unwrap();
}

/// The queued row's `(attempts, upload_id)`, or `None` once it is gone.
fn upload_row(core: &Core, blob_id: &[u8; 16]) -> Option<(i64, Option<String>)> {
    use rusqlite::OptionalExtension;
    core.db()
        .conn()
        .query_row(
            "SELECT attempts, upload_id FROM blob_uploads WHERE blob_id = ?",
            rusqlite::params![&blob_id[..]],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .unwrap()
}

/// A refusal of the upload id itself counts an attempt and drops the id,
/// so the next attempt reserves a fresh one; the row stays queued.
#[tokio::test]
async fn an_upload_refused_for_its_id_counts_an_attempt_and_drops_the_id() {
    let dir = tempfile::tempdir().unwrap();
    let (core, blob_id) = a_queued_upload(dir.path()).await;
    let mut relay = RefusesChunks {
        refusal: || TransportError::Server {
            code: ErrorCode::SyncOpInvalid.as_str(),
            message: "unknown upload".into(),
            retry_after: None,
        },
        inits: 0,
        puts: 0,
    };

    assert_eq!(
        crate::blob_upload::upload_queued_blobs(&core, &mut relay).await,
        Ok(true)
    );
    assert_eq!(relay.inits, 0, "the reserved id is tried first");
    assert_eq!(relay.puts, 1);
    assert_eq!(upload_row(&core, &blob_id), Some((1, None)));

    make_due(&core);
    crate::blob_upload::upload_queued_blobs(&core, &mut relay)
        .await
        .unwrap();
    assert_eq!(relay.inits, 1, "a dropped id is replaced by a fresh init");
}

/// Any other failure counts an attempt and keeps the reserved id, so the
/// retry re-uses the relay's pending upload rather than opening another.
#[tokio::test]
async fn an_upload_that_fails_otherwise_counts_an_attempt_and_keeps_the_id() {
    let dir = tempfile::tempdir().unwrap();
    let (core, blob_id) = a_queued_upload(dir.path()).await;
    let mut relay = RefusesChunks {
        refusal: || TransportError::Unavailable("connection reset".into()),
        inits: 0,
        puts: 0,
    };

    crate::blob_upload::upload_queued_blobs(&core, &mut relay)
        .await
        .unwrap();
    assert_eq!(
        upload_row(&core, &blob_id),
        Some((1, Some("up_reserved".into())))
    );
    make_due(&core);
    crate::blob_upload::upload_queued_blobs(&core, &mut relay)
        .await
        .unwrap();
    assert_eq!(relay.inits, 0, "the kept id is re-used");
    assert_eq!(
        upload_row(&core, &blob_id),
        Some((2, Some("up_reserved".into())))
    );
}

/// A transport with no blob routes ends the drain with `Err(())` and
/// charges the row nothing.
#[tokio::test]
async fn an_upload_over_a_transport_without_blob_routes_is_not_charged() {
    let dir = tempfile::tempdir().unwrap();
    let (core, blob_id) = a_queued_upload(dir.path()).await;
    let mut relay = RefusesChunks {
        refusal: || TransportError::Unsupported,
        inits: 0,
        puts: 0,
    };

    assert_eq!(
        crate::blob_upload::upload_queued_blobs(&core, &mut relay).await,
        Err(())
    );
    assert_eq!(
        upload_row(&core, &blob_id),
        Some((0, Some("up_reserved".into())))
    );
}

/// A queued blob whose chunks are not on this disk is dropped from the
/// queue without asking the relay anything, since no retry can upload it.
#[tokio::test]
async fn an_upload_whose_chunks_are_gone_leaves_the_queue_unsent() {
    let dir = tempfile::tempdir().unwrap();
    let (core, blob_id) = a_queued_upload(dir.path()).await;
    std::fs::remove_dir_all(dir.path().join("blobs")).unwrap();
    let mut relay = RefusesChunks {
        refusal: || TransportError::Unavailable("never reached".into()),
        inits: 0,
        puts: 0,
    };

    assert_eq!(
        crate::blob_upload::upload_queued_blobs(&core, &mut relay).await,
        Ok(true)
    );
    assert_eq!((relay.inits, relay.puts), (0, 0));
    assert_eq!(upload_row(&core, &blob_id), None);
}

/// A clock a test moves by hand, since the retry schedule is a function of it.
#[derive(Debug)]
struct SteppedClock(AtomicU64);

impl SteppedClock {
    fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, AtomicOrdering::SeqCst);
    }
}

impl Clock for SteppedClock {
    fn now_ms(&self) -> u64 {
        self.0.load(AtomicOrdering::SeqCst)
    }
}

/// [`open_arc`] on a clock the test holds.
async fn open_on_a_stepped_clock(dir: &Path) -> (Arc<Core>, Arc<SteppedClock>) {
    let clock = Arc::new(SteppedClock(AtomicU64::new(T0)));
    let cfg = CoreConfig::with_clock(
        dir.to_path_buf(),
        "0.1.0+test",
        clock.clone(),
        Arc::new(SystemRng),
    );
    let core = Core::open(
        cfg,
        Unlock::DevicePaired {
            root: VaultRootKey::from_bytes(ROOT),
            paired: None,
        },
    )
    .await
    .unwrap();
    (Arc::new(core), clock)
}

/// Attach `n` files to one new task, in order, a second apart.
async fn attach_files(core: &Core, clock: &SteppedClock, n: u8) -> Vec<sunrise_domain::Attachment> {
    let task = core
        .submit(Command::CreateTask(TaskDraft {
            title: "File the return".into(),
            ..Default::default()
        }))
        .await
        .unwrap()
        .entity;
    let mut out = Vec::new();
    for i in 0..n {
        out.push(
            core.attach_file(
                task,
                format!("{i}.pdf"),
                "application/pdf".into(),
                &[i + 1; 32],
            )
            .await
            .unwrap(),
        );
        clock.advance(1_000);
    }
    out
}

/// A relay that refuses each chunk while `refusal` says so, by the blob's
/// upload id, and otherwise commits what it is sent. `init` hands out
/// `up_<n>`, counting from one.
struct ScriptedRelay<F: FnMut(&str) -> Option<TransportError> + Send + Sync> {
    refusal: F,
    inits: u32,
    /// The upload id of every chunk sent, refused or not.
    puts: Vec<String>,
    committed: usize,
}

impl<F: FnMut(&str) -> Option<TransportError> + Send + Sync> ScriptedRelay<F> {
    fn new(refusal: F) -> Self {
        Self {
            refusal,
            inits: 0,
            puts: Vec::new(),
            committed: 0,
        }
    }
}

#[async_trait]
impl<F: FnMut(&str) -> Option<TransportError> + Send + Sync> Transport for ScriptedRelay<F> {
    async fn send_frame(&mut self, _f: Vec<u8>) -> Result<(), TransportError> {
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
        _stream_id: &[u8; 16],
        _chunk_count: u32,
        _size_bytes: u64,
    ) -> Result<String, TransportError> {
        self.inits += 1;
        Ok(format!("up_{}", self.inits))
    }
    async fn blob_put_chunk(
        &mut self,
        upload_id: &str,
        _chunk_idx: u32,
        _bytes: &[u8],
    ) -> Result<(), TransportError> {
        self.puts.push(upload_id.to_owned());
        match (self.refusal)(upload_id) {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
    async fn blob_finalize(
        &mut self,
        _upload_id: &str,
        content_hash: &[u8; 32],
        chunk_hashes: &[[u8; 32]],
    ) -> Result<sunrise_sync::BlobCommit, TransportError> {
        self.committed += 1;
        let mut blob_id = [0u8; 16];
        blob_id.copy_from_slice(&content_hash[..16]);
        Ok(sunrise_sync::BlobCommit {
            blob_id,
            size_bytes: 0,
            chunk_count: u32::try_from(chunk_hashes.len()).unwrap(),
        })
    }
}

fn refused() -> TransportError {
    TransportError::Server {
        code: ErrorCode::ValidationField.as_str(),
        message: "refused".into(),
        retry_after: None,
    }
}

const HOUR_MS: u64 = 60 * 60 * 1_000;

/// Eleven failures, one past the ten that used to end it, and a relay that
/// then works: the file still uploads.
#[tokio::test]
async fn an_upload_that_failed_eleven_times_still_uploads_once_the_relay_works() {
    let dir = tempfile::tempdir().unwrap();
    let (core, clock) = open_on_a_stepped_clock(dir.path()).await;
    let att = attach_files(&core, &clock, 1).await.remove(0);

    let mut down = ScriptedRelay::new(|_| Some(refused()));
    for _ in 0..11 {
        crate::blob_upload::upload_queued_blobs(&core, &mut down)
            .await
            .unwrap();
        clock.advance(HOUR_MS);
    }
    assert_eq!(down.puts.len(), 11, "every due drain is a real attempt");
    assert!(core.attachment_upload_pending(&att).unwrap());

    let mut changes = core.changes();
    let mut up = ScriptedRelay::new(|_| None);
    crate::blob_upload::upload_queued_blobs(&core, &mut up)
        .await
        .unwrap();
    assert_eq!(up.committed, 1);
    assert_eq!(
        changes.try_recv().unwrap(),
        DomainEvent::Updated(att.id),
        "a client showing it as not uploaded hears that it now is"
    );
    assert_eq!(upload_row(&core, &att.blob_id), None);
    assert!(!core.attachment_upload_pending(&att).unwrap());
}

/// A row an earlier build left at its ten-attempt cutoff resumes.
#[tokio::test]
async fn a_row_stuck_at_the_old_cutoff_resumes() {
    let dir = tempfile::tempdir().unwrap();
    let (core, clock) = open_on_a_stepped_clock(dir.path()).await;
    let att = attach_files(&core, &clock, 1).await.remove(0);
    core.db()
        .conn()
        .execute(
            "UPDATE blob_uploads SET attempts = 10, last_attempt_ms = ?",
            [i64::try_from(T0).unwrap()],
        )
        .unwrap();
    clock.advance(HOUR_MS);

    let mut up = ScriptedRelay::new(|_| None);
    crate::blob_upload::upload_queued_blobs(&core, &mut up)
        .await
        .unwrap();
    assert_eq!(up.committed, 1);
    assert_eq!(upload_row(&core, &att.blob_id), None);
}

/// Drains run on every submit and every inbound batch. A failed upload waits
/// out its delay however many of them pass, and the delay grows to an hour
/// and no further.
#[tokio::test]
async fn a_failed_upload_is_not_retried_on_every_drain() {
    let dir = tempfile::tempdir().unwrap();
    let (core, clock) = open_on_a_stepped_clock(dir.path()).await;
    attach_files(&core, &clock, 1).await;
    let mut down = ScriptedRelay::new(|_| Some(refused()));

    for _ in 0..50 {
        crate::blob_upload::upload_queued_blobs(&core, &mut down)
            .await
            .unwrap();
    }
    assert_eq!(down.puts.len(), 1, "one attempt, whatever the drain count");

    // A drain a second for a day: the doubling, then one an hour.
    for _ in 0..(24 * 60 * 60) {
        clock.advance(1_000);
        crate::blob_upload::upload_queued_blobs(&core, &mut down)
            .await
            .unwrap();
    }
    assert!(
        (24..=36).contains(&down.puts.len()),
        "about one an hour once the delay is capped, got {}",
        down.puts.len()
    );
}

/// More refused blobs than one drain carries do not keep a good one out.
#[tokio::test]
async fn blobs_the_relay_refuses_do_not_starve_the_one_behind_them() {
    let dir = tempfile::tempdir().unwrap();
    let (core, clock) = open_on_a_stepped_clock(dir.path()).await;
    let atts = attach_files(&core, &clock, 6).await;
    for (i, att) in atts.iter().enumerate() {
        core.record_blob_upload_id(&att.blob_id, &format!("up_file_{i}"))
            .unwrap();
    }
    let good = "up_file_5";
    let mut relay = ScriptedRelay::new(|id| (id != good).then(refused));

    // Hours apart, so every refused blob is due again each time.
    for _ in 0..2 {
        crate::blob_upload::upload_queued_blobs(&core, &mut relay)
            .await
            .unwrap();
        clock.advance(HOUR_MS);
    }
    assert_eq!(relay.committed, 1);
    assert_eq!(upload_row(&core, &atts[5].blob_id), None);
}

/// A link that keeps failing says nothing about the file, so its delay stops
/// at minutes: a device back on a good network does not wait an hour.
#[tokio::test]
async fn a_failing_link_is_retried_within_minutes_however_long_it_failed() {
    let dir = tempfile::tempdir().unwrap();
    let (core, clock) = open_on_a_stepped_clock(dir.path()).await;
    attach_files(&core, &clock, 1).await;
    let mut offline = ScriptedRelay::new(|_| Some(TransportError::Unavailable("reset".into())));
    for _ in 0..30 {
        crate::blob_upload::upload_queued_blobs(&core, &mut offline)
            .await
            .unwrap();
        clock.advance(HOUR_MS);
    }
    crate::blob_upload::upload_queued_blobs(&core, &mut offline)
        .await
        .unwrap();

    clock.advance(6 * 60 * 1_000);
    let mut up = ScriptedRelay::new(|_| None);
    crate::blob_upload::upload_queued_blobs(&core, &mut up)
        .await
        .unwrap();
    assert_eq!(up.committed, 1);
}

/// A clock set back leaves the last attempt in the future. The row is due
/// rather than waiting out the skew.
#[tokio::test]
async fn an_upload_last_tried_in_the_future_is_due() {
    let dir = tempfile::tempdir().unwrap();
    let (core, clock) = open_on_a_stepped_clock(dir.path()).await;
    attach_files(&core, &clock, 1).await;
    core.db()
        .conn()
        .execute(
            "UPDATE blob_uploads SET attempts = 3, last_attempt_ms = ?",
            [i64::try_from(T0 + 1_000 * HOUR_MS).unwrap()],
        )
        .unwrap();
    let mut up = ScriptedRelay::new(|_| None);
    crate::blob_upload::upload_queued_blobs(&core, &mut up)
        .await
        .unwrap();
    assert_eq!(up.committed, 1);
}

/// The relay's `429`, naming how long to wait.
fn rate_limited(wait_secs: u64) -> TransportError {
    TransportError::Server {
        code: ErrorCode::RateLimited.as_str(),
        message: "slow down".into(),
        retry_after: Some(Duration::from_secs(wait_secs)),
    }
}

/// A relay's per-minute byte budget is smaller than the largest attachment.
/// A chunk it answers `429` is sent again after the wait it named, in the
/// same attempt: starting over from the first chunk would spend the budget on
/// the same bytes every time and never finish.
#[tokio::test(start_paused = true)]
async fn a_rate_limited_chunk_waits_and_continues_the_same_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let (core, clock) = open_on_a_stepped_clock(dir.path()).await;
    let att = attach_files(&core, &clock, 1).await.remove(0);
    let mut limited = 3;
    let mut relay = ScriptedRelay::new(move |_| {
        (limited > 0).then(|| {
            limited -= 1;
            rate_limited(1)
        })
    });
    crate::blob_upload::upload_queued_blobs(&core, &mut relay)
        .await
        .unwrap();
    assert_eq!((relay.puts.len(), relay.committed), (4, 1));
    assert_eq!(upload_row(&core, &att.blob_id), None);
}

/// A relay that never stops answering `429` ends the attempt instead of
/// holding the session, and the file stays queued.
#[tokio::test(start_paused = true)]
async fn a_relay_that_only_rate_limits_does_not_hold_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let (core, clock) = open_on_a_stepped_clock(dir.path()).await;
    let att = attach_files(&core, &clock, 1).await.remove(0);
    let mut relay = ScriptedRelay::new(|_| Some(rate_limited(1)));
    let started = tokio::time::Instant::now();
    crate::blob_upload::upload_queued_blobs(&core, &mut relay)
        .await
        .unwrap();
    assert!(started.elapsed() <= Duration::from_secs(120));
    assert_eq!(upload_row(&core, &att.blob_id).unwrap().0, 1);
}

/// A relay with a small budget asks for a long wait per chunk. Any wait that
/// fits the attempt's total is taken: ending the attempt there would restart
/// the file from its first chunk every time.
#[tokio::test(start_paused = true)]
async fn a_long_wait_within_the_total_continues_the_same_attempt() {
    let dir = tempfile::tempdir().unwrap();
    let (core, clock) = open_on_a_stepped_clock(dir.path()).await;
    let att = attach_files(&core, &clock, 1).await.remove(0);
    let mut limited = 3;
    let mut relay = ScriptedRelay::new(move |_| {
        (limited > 0).then(|| {
            limited -= 1;
            rate_limited(20)
        })
    });
    let started = tokio::time::Instant::now();
    crate::blob_upload::upload_queued_blobs(&core, &mut relay)
        .await
        .unwrap();
    assert_eq!((relay.puts.len(), relay.committed), (4, 1));
    assert!(started.elapsed() >= Duration::from_secs(60));
    assert_eq!(upload_row(&core, &att.blob_id), None);
}

/// A wait that would pass the attempt's total is not started: the attempt ends
/// with what it has waited so far, and the file stays queued.
#[tokio::test(start_paused = true)]
async fn a_wait_past_the_total_ends_the_attempt_without_waiting() {
    for (wait_secs, puts, waited_secs) in [(61, 1, 0), (25, 3, 50)] {
        let dir = tempfile::tempdir().unwrap();
        let (core, clock) = open_on_a_stepped_clock(dir.path()).await;
        let att = attach_files(&core, &clock, 1).await.remove(0);
        let mut relay = ScriptedRelay::new(|_| Some(rate_limited(wait_secs)));
        let started = tokio::time::Instant::now();
        crate::blob_upload::upload_queued_blobs(&core, &mut relay)
            .await
            .unwrap();
        assert_eq!((relay.puts.len(), relay.committed), (puts, 0));
        let waited = started.elapsed().as_secs();
        assert!(
            (waited_secs..waited_secs + 5).contains(&waited),
            "waited {waited} s on a {wait_secs} s Retry-After"
        );
        assert_eq!(upload_row(&core, &att.blob_id).unwrap().0, 1);
    }
}
