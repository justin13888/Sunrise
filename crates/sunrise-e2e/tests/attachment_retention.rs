//! What is left of a file once its task is deleted (#1490), over the real
//! relay with devices it can tell apart, and one clock for everybody that a
//! test moves on by hand.
//!
//! * [`a_removed_file_is_gone_30_days_after_its_last_deletion`].
//! * [`a_restore_made_offline_keeps_the_file`].
//! * [`a_restore_made_offline_survives_a_session_cut_anywhere`].
//!
//! Every order in which these can happen is `sunrise_core`'s
//! `blob_removal::tests::simulation`, over a model of the relay.

#![allow(clippy::missing_panics_doc)]

use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use sunrise_core::{BoxTransport, Clock, Command, Core, SystemClock, TransportFactory};
use sunrise_crypto::blob_chunk::CHUNK_PLAINTEXT_LEN;
use sunrise_domain::{Attachment, TaskDraft};
use sunrise_e2e::chaos::cut::Cut;
use sunrise_e2e::{
    open_core_offline, open_paired_core_offline, signed_ws_factory, spawn_relay_with, wait_live,
};
use sunrise_id::EntityRef;
use sunrise_server::store::NewDevice;
use sunrise_server::{ServerConfig, ServerState, StaticVerifier, Subject};
use tokio::task::JoinHandle;

const ISSUER: &str = "https://idp.example";
const BEARER: &str = "alice-token";
const ROOT: [u8; 32] = [0x5c; 32];
const TIMEOUT: Duration = Duration::from_secs(60);
const HOUR_MS: u64 = 60 * 60 * 1000;
const DAY_MS: u64 = 24 * HOUR_MS;
/// More messages than a device needs to come back with one restore.
const CUTS: i64 = 30;

/// The system's clock, and as far ahead as a test has moved it.
#[derive(Debug, Default)]
struct Ahead(AtomicU64);

impl Ahead {
    fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::Relaxed);
    }
}

impl Clock for Ahead {
    fn now_ms(&self) -> u64 {
        SystemClock.now_ms() + self.0.load(Ordering::Relaxed)
    }
    fn timezone(&self) -> String {
        "UTC".to_owned()
    }
}

impl sunrise_server::Clock for Ahead {
    fn now_ms(&self) -> u64 {
        Clock::now_ms(self)
    }
}

/// The relay, and what a test asks of it directly.
struct Relay {
    addr: SocketAddr,
    clock: Arc<Ahead>,
    state: ServerState,
    account_id: String,
    serving: JoinHandle<()>,
}

impl Relay {
    async fn spawn() -> Self {
        let config = ServerConfig {
            oidc_issuer: Some(ISSUER.to_owned()),
            oidc_client_id: Some("sunrise".to_owned()),
            ..ServerConfig::default()
        };
        let clock = Arc::new(Ahead::default());
        let subject = Subject::new(ISSUER, "alice");
        let mut held = None;
        let (addr, serving) = spawn_relay_with(config, |mut state| {
            state.clock = clock.clone();
            let known = StaticVerifier::default().with(BEARER, subject.clone());
            let state = state.with_verifier(Arc::new(known));
            held = Some(state.clone());
            state
        })
        .await;
        let state = held.expect("the harness hands back the relay's own state");
        let account_id = state
            .store
            .resolve_account(&subject, true, Clock::now_ms(&*clock))
            .await
            .expect("the account the bearer maps to")
            .account_id;
        Self {
            addr,
            clock,
            state,
            account_id,
            serving,
        }
    }

    /// Register `core`'s device, returning the relay's id for it.
    async fn register(&self, core: &Core) -> String {
        let device = NewDevice {
            device_pub_s: sunrise_http_sig::device_pub_b64(&core.device_signing_pub()),
            device_pub_d: None,
            device_cert: None,
            vault_device_id: Some(sunrise_id::crockford::encode_bytes(&core.device_id())),
            nickname: "a device".to_owned(),
            platform: "linux".to_owned(),
            app_version: None,
        };
        self.state
            .store
            .register_device(&self.account_id, &device, Clock::now_ms(&*self.clock))
            .await
            .expect("register the device")
            .device_id
    }

    async fn go_online(&self, core: &Arc<Core>, device_id: &str) {
        self.dial(core, device_id, None);
        wait_live(core, TIMEOUT).await;
    }

    /// Start `core`'s sync, on a link that carries as many messages as `left`
    /// says where it says so.
    fn dial(&self, core: &Arc<Core>, device_id: &str, left: Option<Arc<AtomicI64>>) {
        core.sync_credential().set(Some(BEARER.to_owned()));
        let whole = signed_ws_factory(self.addr, core.device_signer(device_id.to_owned()));
        let Some(left) = left else {
            core.start_sync(whole).expect("start sync");
            return;
        };
        let factory: TransportFactory = Arc::new(move |read| {
            let (dial, left) = (whole(read), left.clone());
            Box::pin(async move {
                let link = dial.await?;
                Ok(Box::new(Cut::new(link, left)) as BoxTransport)
            })
        });
        core.start_sync(factory).expect("start sync");
    }

    async fn reopen(&self, dir: &Path) -> Arc<Core> {
        open_core_offline(dir, ROOT, self.addr, self.clock.clone()).await
    }

    /// How many blobs a maintenance pass collects now.
    async fn collected(&self) -> u64 {
        sunrise_server::admin::maintenance::run(&self.state, Clock::now_ms(&*self.clock), false)
            .await
            .expect("a maintenance pass")
            .blobs_collected
    }

    async fn removals(&self) -> u64 {
        self.state
            .store
            .stats()
            .await
            .expect("the relay's counts")
            .blob_tombstones
    }
}

/// Two devices of one account online, and a file that both of them have.
struct Pair {
    relay: Relay,
    dirs: [tempfile::TempDir; 2],
    ids: [String; 2],
    a: Arc<Core>,
    b: Arc<Core>,
    task: EntityRef,
    att: Attachment,
    bytes: Vec<u8>,
}

impl Pair {
    async fn new() -> Self {
        let relay = Relay::spawn().await;
        let dirs = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let a = relay.reopen(dirs[0].path()).await;
        let b = open_paired_core_offline(dirs[1].path(), &a, relay.addr, relay.clock.clone()).await;
        let ids = [relay.register(&a).await, relay.register(&b).await];
        relay.go_online(&a, &ids[0]).await;
        relay.go_online(&b, &ids[1]).await;

        let task = a
            .submit(Command::CreateTask(TaskDraft {
                title: "Send the plan".into(),
                ..Default::default()
            }))
            .await
            .expect("create task")
            .entity;
        let bytes: Vec<u8> = (0..CHUNK_PLAINTEXT_LEN + 9)
            .map(|i| u8::try_from(i % 251).expect("a modulus below 256 fits a byte"))
            .collect();
        let att = a
            .attach_file(task, "plan.pdf".into(), "application/pdf".into(), &bytes)
            .await
            .expect("attach the file");
        until("both devices have the file", || {
            b.attachment_is_local(&att).unwrap_or(false)
        })
        .await;
        Self {
            relay,
            dirs,
            ids,
            a,
            b,
            task,
            att,
            bytes,
        }
    }

    async fn close(self) {
        self.a.shutdown().await;
        self.b.shutdown().await;
        self.relay.serving.abort();
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(TIMEOUT, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting until {what}"));
}

/// Three of the harness's resync rounds, in each of which a device says what
/// it has applied and settles its removals.
async fn a_while() {
    tokio::time::sleep(Duration::from_millis(900)).await;
}

/// Restored on the 29th day and deleted again, the file has 30 days again.
/// When those are over it goes from both devices and from the relay, whose own
/// wait is the same one and not another.
#[tokio::test(flavor = "multi_thread")]
async fn a_removed_file_is_gone_30_days_after_its_last_deletion() {
    let p = Pair::new().await;
    let submit = |cmd| async { p.a.submit(cmd).await.expect("submit") };
    let here = || {
        p.a.attachment_is_local(&p.att).expect("locality")
            && p.b.attachment_is_local(&p.att).expect("locality")
    };
    submit(Command::DeleteTask(p.task)).await;
    a_while().await;
    assert_eq!(p.relay.removals().await, 1);
    p.relay.clock.advance(29 * DAY_MS);
    submit(Command::Restore(p.task)).await;
    a_while().await;
    assert_eq!(p.relay.removals().await, 0, "called off");

    submit(Command::DeleteTask(p.task)).await;
    a_while().await;
    p.relay.clock.advance(29 * DAY_MS);
    a_while().await;
    assert_eq!(p.relay.collected().await, 0);
    assert!(
        here(),
        "58 days after the first deletion, 29 after this one"
    );

    p.relay.clock.advance(DAY_MS);
    a_while().await;
    p.relay.clock.advance(HOUR_MS);
    assert_eq!(p.relay.collected().await, 1);
    until("the file has left both devices", || {
        !p.a.attachment_is_local(&p.att).expect("locality")
            && !p.b.attachment_is_local(&p.att).expect("locality")
    })
    .await;
    p.close().await;
}

/// One device restores the task on day 20 with no network, and is back on day
/// 40. The relay has kept its copy, because that device had not said since
/// the period ended that it told of all it restored, and the other device has let its own go.
#[tokio::test(flavor = "multi_thread")]
async fn a_restore_made_offline_keeps_the_file() {
    let Pair {
        relay,
        dirs,
        ids,
        a,
        b,
        task,
        att,
        bytes,
    } = Pair::new().await;
    a.submit(Command::DeleteTask(task)).await.expect("delete");
    a_while().await;
    b.shutdown().await;
    drop(b);
    relay.clock.advance(20 * DAY_MS);
    let b = relay.reopen(dirs[1].path()).await;
    b.submit(Command::Restore(task)).await.expect("restore");

    relay.clock.advance(20 * DAY_MS);
    until("the other device has let go", || {
        !a.attachment_is_local(&att).expect("locality")
    })
    .await;
    relay.clock.advance(HOUR_MS);
    a_while().await;
    assert_eq!(relay.collected().await, 0, "one device is still to come");

    relay.go_online(&b, &ids[1]).await;
    until("the other device has it again", || {
        a.attachment_is_local(&att).expect("locality")
    })
    .await;
    assert_eq!(a.attachment_bytes(att.id).await.expect("read"), bytes);
    assert_eq!(relay.removals().await, 0);
    relay.clock.advance(2 * HOUR_MS);
    a_while().await;
    assert_eq!(relay.collected().await, 0);
    a.shutdown().await;
    b.shutdown().await;
    relay.serving.abort();
}

/// The same restore, by a device that has no copy of the file and is cut off
/// in its first session back, after `messages` of them. It stays away for two
/// days more, in which the relay and the other device do as they please.
async fn cut_after(messages: i64) {
    let Pair {
        relay,
        dirs,
        ids,
        a,
        b,
        task,
        att,
        bytes,
    } = Pair::new().await;
    a.submit(Command::DeleteTask(task)).await.expect("delete");
    a_while().await;
    b.shutdown().await;
    drop(b);
    relay.clock.advance(20 * DAY_MS);
    let b = relay.reopen(dirs[1].path()).await;
    // Its cache is empty, so the relay's copy is the last one in the end.
    b.clear_attachment_cache().expect("clear the cache");
    assert!(!b.attachment_is_local(&att).expect("locality"));
    b.submit(Command::Restore(task)).await.expect("restore");
    relay.clock.advance(20 * DAY_MS);
    until("the other device has let go", || {
        !a.attachment_is_local(&att).expect("locality")
    })
    .await;

    let left = Arc::new(AtomicI64::new(messages));
    relay.dial(&b, &ids[1], Some(left.clone()));
    until("the link is down", || left.load(Ordering::SeqCst) < 0).await;
    b.shutdown().await;
    drop(b);
    for _ in 0..2 {
        a_while().await;
        relay.clock.advance(DAY_MS);
        a_while().await;
        assert_eq!(relay.collected().await, 0, "cut after {messages}");
    }

    let b = relay.reopen(dirs[1].path()).await;
    relay.go_online(&b, &ids[1]).await;
    until(&format!("the file is back, cut after {messages}"), || {
        a.attachment_is_local(&att).expect("locality")
    })
    .await;
    // What was cleared from the cache comes back when somebody asks for it.
    b.fetch_attachment(att.id).await.expect("fetch");
    assert_eq!(b.attachment_bytes(att.id).await.expect("read"), bytes);
    assert_eq!(relay.removals().await, 0, "cut after {messages}");
    a.shutdown().await;
    b.shutdown().await;
    relay.serving.abort();
}

/// Every message of that session in turn is the first one lost, the ones that
/// say what the device has applied and what it restored among them.
#[tokio::test(flavor = "multi_thread")]
async fn a_restore_made_offline_survives_a_session_cut_anywhere() {
    for from in (0..CUTS).step_by(6) {
        let cases: Vec<_> = (from..from + 6)
            .map(|n| tokio::spawn(cut_after(n)))
            .collect();
        for case in cases {
            case.await.expect("every case");
        }
    }
}
