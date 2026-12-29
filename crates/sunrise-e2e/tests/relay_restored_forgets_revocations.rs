//! Issue #1593: a relay put back from a backup serves no device that was revoked
//! since the backup was taken, and refuses none that was let back in, once a
//! device that knows connects (ADR-0086 §6).
//!
//! Real `Core`s, and a relay that requires the device binding, over files that
//! are backed up and later put back. The assertions are on the relay's own row
//! and on a signed request of the device in question.

#![allow(clippy::missing_panics_doc, clippy::doc_markdown)]

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use sunrise_cbor::version::{
    CRYPTO_SUITE_V, DOC_SCHEMA_FLOOR, DOC_SCHEMA_V, ENVELOPE_FORMAT_V, WIRE_PROTO_V,
};
use sunrise_cbor::{write_prefix, MagicKind, MAGIC_LEN};
use sunrise_core::feature::{REVOKE_WITHDRAW_AUTHORITY_FEATURE, REVOKE_WITHDRAW_FEATURE};
use sunrise_core::{Clock, Command, Core, Query, QueryResult, RevokeReason, SystemClock};
use sunrise_e2e::{
    open_core_offline, open_paired_core_offline, signed_ws_factory, spawn_relay_with, wait_live,
    wait_pending_zero,
};
use sunrise_id::{EntityKind, EntityRef};
use sunrise_server::relay::FrameHead;
use sunrise_server::relay_log::{account_key, DurableCaps};
use sunrise_server::store::NewDevice;
use sunrise_server::{MetadataStore, ServerConfig, StaticVerifier, Store, Subject};
use sunrise_sync::{ReinstateOutcome, SseTransport, ToldRevocation, Transport};
use sunrise_wire_protocol::{
    encode_frame, FrameFlags, Hello, MsgKind, OpBatchPayload, REQUIRED_CLIENT_BITS,
    REQUIRED_SERVER_BITS,
};
use tokio::task::JoinHandle;

const ISSUER: &str = "https://idp.example";
const BEARER: &str = "alice-token";
const ROOT: [u8; 32] = [0x6d; 32];
const TIMEOUT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(25);

/// A relay whose files are all in one directory.
struct Relay {
    addr: SocketAddr,
    task: JoinHandle<()>,
    store: Arc<dyn MetadataStore>,
    account: String,
}

impl Relay {
    async fn on(data: &Path) -> Self {
        let config = ServerConfig {
            oidc_issuer: Some(ISSUER.to_owned()),
            oidc_client_id: Some("sunrise".to_owned()),
            sqlite_path: Some(data.join("meta.db")),
            ..ServerConfig::default()
        };
        assert!(config.device_sig_required());
        let subject = Subject::new(ISSUER, "alice");
        let mut captured: Option<Arc<dyn MetadataStore>> = None;
        let (addr, task) = spawn_relay_with(config, |state| {
            captured = Some(state.store.clone());
            let verifier = StaticVerifier::default().with(BEARER, subject.clone());
            state.with_verifier(Arc::new(verifier))
        })
        .await;
        let store = captured.expect("the harness hands back the relay's own store");
        let account = store
            .as_sqlite()
            .expect("the default store is SQLite")
            .resolve_account(&subject, true, SystemClock.now_ms())
            .expect("the account the bearer maps to")
            .account_id;
        Self {
            addr,
            task,
            store,
            account,
        }
    }

    async fn stop(self) {
        self.task.abort();
        let _ = self.task.await;
    }

    fn sqlite(&self) -> &Store {
        self.store.as_sqlite().unwrap()
    }

    /// Whether every row of `core`'s device is revoked here.
    fn refuses(&self, core: &Core) -> bool {
        let id = sunrise_id::crockford::encode_bytes(&core.device_id());
        let devices = self.sqlite().list_devices(&self.account).unwrap();
        let mut rows = devices
            .iter()
            .filter(|d| d.vault_device_id.as_ref() == Some(&id))
            .peekable();
        assert!(rows.peek().is_some(), "the relay has a row of it");
        rows.all(|d| d.revoked)
    }

    /// Start `core`'s sync as the device it is registered as here, registering it
    /// if it is not.
    fn connect(&self, core: &Arc<Core>) {
        let row = self.row_of(core);
        core.sync_credential().set(Some(BEARER.to_owned()));
        core.start_sync(signed_ws_factory(self.addr, core.device_signer(row)))
            .expect("start sync");
    }

    /// The relay's id for `core`'s device.
    fn row_of(&self, core: &Core) -> String {
        let device = NewDevice {
            device_pub_s: sunrise_http_sig::device_pub_b64(&core.device_signing_pub()),
            device_pub_d: None,
            device_cert: None,
            vault_device_id: Some(sunrise_id::crockford::encode_bytes(&core.device_id())),
            nickname: "device".to_owned(),
            platform: "linux".to_owned(),
            app_version: None,
        };
        let known = self.sqlite().list_devices(&self.account).unwrap();
        let known = known.iter().find(|d| d.device_pub_s == device.device_pub_s);
        known.map_or_else(
            || {
                self.sqlite()
                    .register_device(&self.account, &device, SystemClock.now_ms())
                    .expect("register the device")
                    .device_id
            },
            |d| d.device_id.clone(),
        )
    }

    fn transport_of(&self, core: &Arc<Core>) -> SseTransport {
        SseTransport::connect_with_bearer(&format!("http://{}", self.addr), Some(BEARER))
            .with_device_signer(core.device_signer(self.row_of(core)))
    }

    /// Whether a session of `core`'s, begun now, is served.
    async fn serves(&self, core: &Arc<Core>) -> bool {
        self.session_of(core).await.is_some()
    }

    /// A session of `core`'s, if one is served.
    async fn session_of(&self, core: &Arc<Core>) -> Option<SseTransport> {
        let hello = Hello {
            client_app_v: "1.0.0+test".into(),
            client_platform: "test".into(),
            wire_proto_supported: vec![u32::from(WIRE_PROTO_V)],
            doc_schema_min: u32::from(DOC_SCHEMA_FLOOR),
            doc_schema_max: u32::from(DOC_SCHEMA_V),
            crypto_suite_supported: vec![u32::from(CRYPTO_SUITE_V)],
            capabilities: REQUIRED_CLIENT_BITS.0 | REQUIRED_SERVER_BITS.0,
            trace: "01HXTRACE000000000000000000".into(),
        };
        let mut payload = Vec::new();
        ciborium::ser::into_writer(&hello, &mut payload).unwrap();
        let hello = encode_frame(MsgKind::Hello, FrameFlags::EMPTY, &payload).unwrap();
        let mut transport = self.transport_of(core);
        transport.send_frame(hello).await.ok()?;
        transport.recv_frame().await.ok()??;
        Some(transport)
    }
}

async fn close(core: Arc<Core>) {
    core.shutdown().await;
}

async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while !done() {
        assert!(tokio::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(POLL).await;
    }
}

/// What `core`'s vault says of `other`: whether it is revoked, or `None` where it
/// does not know it.
async fn revoked_in(core: &Core, other: [u8; 16]) -> Option<bool> {
    match core.query(Query::DeviceList).await.expect("device list") {
        QueryResult::Devices(rows) => rows
            .iter()
            .find(|d| d.device_id == other)
            .map(|d| d.revoked),
        other => panic!("expected Devices, got {other:?}"),
    }
}

async fn wait_revoked_in(core: &Core, other: [u8; 16], want: bool) {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    while revoked_in(core, other).await != Some(want) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "never read that the device is revoked: {want}"
        );
        tokio::time::sleep(POLL).await;
    }
}

async fn wait_can_withdraw(core: &Core) {
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    let lacks = |feature| !core.devices_lacking_feature(feature).unwrap().is_empty();
    while lacks(REVOKE_WITHDRAW_FEATURE) || lacks(REVOKE_WITHDRAW_AUTHORITY_FEATURE) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "never learned what the other devices can read"
        );
        tokio::time::sleep(POLL).await;
    }
}

fn entity(core: &Core) -> EntityRef {
    EntityRef::new(EntityKind::Device, core.device_id())
}

async fn revoke(by: &Core, whom: &Core) {
    by.submit(Command::RevokeDevice {
        device_id: entity(whom),
        reason: RevokeReason::Lost,
    })
    .await
    .expect("revoke");
}

async fn withdraw(by: &Core, whom: &Core) {
    // The relay takes a reinstatement only when it is signed in a later second
    // than the revocation.
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    by.submit(Command::WithdrawRevocation {
        device_id: entity(whom),
    })
    .await
    .expect("withdraw");
}

/// Three devices of one account on one relay, and the directories they and the
/// relay keep their files in.
struct World {
    dirs: Vec<tempfile::TempDir>,
    data: tempfile::TempDir,
    backup: tempfile::TempDir,
    clock: Arc<dyn Clock>,
}

impl World {
    async fn new() -> (Self, Relay, [Arc<Core>; 3]) {
        let it = Self {
            dirs: (0..3).map(|_| tempfile::tempdir().unwrap()).collect(),
            data: tempfile::tempdir().unwrap(),
            backup: tempfile::tempdir().unwrap(),
            clock: Arc::new(SystemClock),
        };
        let relay = Relay::on(it.data.path()).await;
        let a = it.reopen(&relay, 0).await;
        relay.connect(&a);
        let mut paired = Vec::new();
        for dir in &it.dirs[1..] {
            let clock = it.clock.clone();
            let core = open_paired_core_offline(dir.path(), &a, relay.addr, clock).await;
            relay.connect(&core);
            paired.push(core);
        }
        let [b, c] = paired.try_into().unwrap();
        for core in [&a, &b, &c] {
            wait_live(core, TIMEOUT).await;
            wait_can_withdraw(core).await;
        }
        for other in [&b, &c] {
            wait_revoked_in(&a, other.device_id(), false).await;
        }
        wait_revoked_in(&c, b.device_id(), false).await;
        (it, relay, [a, b, c])
    }

    /// Device `n`, closed before, without a connection.
    async fn reopen(&self, relay: &Relay, n: usize) -> Arc<Core> {
        let clock = self.clock.clone();
        open_core_offline(self.dirs[n].path(), ROOT, relay.addr, clock).await
    }

    fn back_up(&self) {
        let db = Store::open(Some(&self.data.path().join("meta.db"))).unwrap();
        db.backup_to(&self.backup.path().join("meta.db")).unwrap();
    }

    /// Close every device, and put the relay back as it was at the backup.
    async fn restore(&self, relay: Relay, cores: [Arc<Core>; 3]) -> Relay {
        for core in cores {
            close(core).await;
        }
        relay.stop().await;
        Relay::on(self.backup.path()).await
    }
}

/// A revoked B after the backup. C did not, and only it comes back: it has read
/// the revocation, and tells the restored relay. It is still A, and not C, that
/// can have it undone.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_revoked_since_the_backup_is_refused_again() {
    let (world, relay, [a, b, c]) = World::new().await;
    for core in [&a, &b, &c] {
        wait_pending_zero(core, TIMEOUT).await;
    }
    world.back_up();
    revoke(&a, &b).await;
    wait_until("the relay is told", || relay.refuses(&b)).await;
    wait_revoked_in(&c, b.device_id(), true).await;
    wait_pending_zero(&a, TIMEOUT).await;

    let relay = world.restore(relay, [a, b, c]).await;
    let b = world.reopen(&relay, 1).await;
    assert!(!relay.refuses(&b), "the backup knows nothing of it");
    assert!(relay.serves(&b).await);

    let c = world.reopen(&relay, 2).await;
    relay.connect(&c);
    wait_until("the restored relay is told", || relay.refuses(&b)).await;
    assert!(!relay.serves(&b).await);

    let by_c = relay
        .transport_of(&c)
        .reinstate_device(b.device_id())
        .await
        .expect("the relay answers C");
    assert_eq!(by_c, ReinstateOutcome::NotRevoker);
    let a = world.reopen(&relay, 0).await;
    relay.connect(&a);
    wait_live(&a, TIMEOUT).await;
    withdraw(&a, &b).await;
    wait_until("A has it undone", || !relay.refuses(&b)).await;
    assert!(relay.serves(&b).await);

    // C reads the withdrawal, and does not tell of the revocation again.
    wait_revoked_in(&c, b.device_id(), false).await;
    wait_pending_zero(&c, TIMEOUT).await;
    close(c).await;
    let c = world.reopen(&relay, 2).await;
    relay.connect(&c);
    wait_live(&c, TIMEOUT).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!relay.refuses(&b));
    for core in [a, b, c] {
        close(core).await;
    }
    relay.stop().await;
}

/// An op of the vault-meta stream in `device`'s name that `device` did not write,
/// further on than any device gets.
fn forged(device: [u8; 16], seq: u64) -> Vec<u8> {
    use ciborium::value::Value;
    let int = |n: u64| Value::Integer(n.into());
    let fields = vec![
        (int(1), int(ENVELOPE_FORMAT_V.into())),
        (int(2), Value::Bytes(vec![0; 16])),
        (int(3), Value::Bytes(device.to_vec())),
        (int(4), int(seq)),
        (int(10), Value::Bytes(vec![1; 32])),
        (int(11), Value::Bytes(vec![2; 64])),
    ];
    let mut out = vec![0; MAGIC_LEN];
    write_prefix(&mut out, MagicKind::OpEnvelope, ENVELOPE_FORMAT_V);
    ciborium::ser::into_writer(&Value::Map(fields), &mut out).unwrap();
    out
}

fn batch_of(op: Vec<u8>) -> Vec<u8> {
    let batch = OpBatchPayload {
        ops: vec![op],
        batch_id: 1,
        stream_id: [0; 16],
    };
    encode_frame(
        MsgKind::OpBatch,
        FrameFlags::EMPTY,
        &batch.encode().unwrap(),
    )
    .unwrap()
}

/// B does what it can to stay: ops in A's name with numbers no device reaches,
/// one in the relay's log since before the backup and one it sends once the
/// restored relay serves it again. C still has it refused, and the relay takes
/// no such op.
#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_device_cannot_hold_its_revocation_up() {
    let (world, relay, [a, b, c]) = World::new().await;
    for core in [&a, &b, &c] {
        wait_pending_zero(core, TIMEOUT).await;
    }
    // As a relay from before this took it.
    let head = [FrameHead {
        device_id: a.device_id(),
        max_seq: 1 << 40,
    }];
    let key = (account_key(&relay.account), [0; 16]);
    let frame = batch_of(forged(a.device_id(), 1 << 40));
    let caps = DurableCaps::default();
    let now_ms = SystemClock.now_ms();
    relay
        .sqlite()
        .relay_append(&relay.account, key, &frame, &head, 1, None, 0, now_ms, caps)
        .unwrap();
    world.back_up();
    revoke(&a, &b).await;
    wait_until("the relay is told", || relay.refuses(&b)).await;
    wait_revoked_in(&c, b.device_id(), true).await;
    wait_pending_zero(&a, TIMEOUT).await;

    let by = a.device_id();
    let relay = world.restore(relay, [a, b, c]).await;
    let b = world.reopen(&relay, 1).await;
    let mut session = relay.session_of(&b).await.expect("B is served again");
    let sent = session.send_frame(batch_of(forged(by, u64::MAX))).await;
    assert!(sent.is_err(), "an op of another device's is not taken");

    let c = world.reopen(&relay, 2).await;
    relay.connect(&c);
    wait_until("the restored relay is told", || relay.refuses(&b)).await;
    assert!(!relay.serves(&b).await);
    for core in [b, c] {
        close(core).await;
    }
    relay.stop().await;
}

/// A took its revocation of B back, and C tells of it as it knew it before. The
/// relay believes the ops A's client sealed, in its log and once retention has
/// deleted them, so B stays. It is the test that fails where the relay's check of a
/// signature is no longer that of `sunrise-crypto`.
#[tokio::test(flavor = "multi_thread")]
async fn a_real_op_the_teller_has_not_read_keeps_the_device_in() {
    let (_world, relay, [a, b, c]) = World::new().await;
    let key = (account_key(&relay.account), [0; 16]);
    let head_of_a = || relay.sqlite().relay_device_heads(key).unwrap()[&a.device_id()];
    revoke(&a, &b).await;
    wait_until("the relay is told", || relay.refuses(&b)).await;
    wait_pending_zero(&a, TIMEOUT).await;
    let mut told = ToldRevocation {
        device_id: b.device_id(),
        device_key: Some(b.device_signing_pub()),
        revoked_by: a.device_signing_pub(),
        revoked_at_ms: SystemClock.now_ms(),
        stream_id: [0; 16],
        maker: a.device_id(),
        seen_seq: head_of_a(),
    };
    withdraw(&a, &b).await;
    wait_until("the relay lets it in", || !relay.refuses(&b)).await;
    wait_pending_zero(&a, TIMEOUT).await;
    assert!(
        head_of_a() > told.seen_seq,
        "the withdrawal is an op of A's"
    );

    // Closed, so that A writes nothing more.
    let mut by_c = relay.transport_of(&c);
    for core in [&a, &b, &c] {
        core.shutdown().await;
    }
    assert!(!by_c.tell_revocation(&told).await.expect("an answer"));
    assert!(!relay.refuses(&b));

    let caps = DurableCaps {
        max_bytes: 1,
        ..DurableCaps::default()
    };
    let now_ms = SystemClock.now_ms();
    relay
        .sqlite()
        .relay_append(&relay.account, key, b"last", &[], 0, None, 0, now_ms, caps)
        .unwrap();
    assert_eq!(relay.sqlite().relay_len(key).unwrap(), 1);
    assert!(!by_c.tell_revocation(&told).await.expect("an answer"));
    assert!(!relay.refuses(&b));

    // Nothing else kept it in.
    told.seen_seq = head_of_a();
    assert!(by_c.tell_revocation(&told).await.expect("an answer"));
    assert!(relay.refuses(&b));
    relay.stop().await;
}

/// A revoked B before the backup and took it back after it. The restored relay
/// refuses B, until A connects.
#[tokio::test(flavor = "multi_thread")]
async fn a_revocation_taken_back_since_the_backup_is_taken_back_again() {
    let (world, relay, [a, b, c]) = World::new().await;
    revoke(&a, &b).await;
    wait_until("the relay is told", || relay.refuses(&b)).await;
    wait_revoked_in(&c, b.device_id(), true).await;
    wait_pending_zero(&a, TIMEOUT).await;
    world.back_up();
    withdraw(&a, &b).await;
    wait_until("the relay lets it in", || !relay.refuses(&b)).await;
    wait_revoked_in(&c, b.device_id(), false).await;
    wait_pending_zero(&a, TIMEOUT).await;

    let relay = world.restore(relay, [a, b, c]).await;
    let b = world.reopen(&relay, 1).await;
    assert!(relay.refuses(&b), "the backup knows only the revocation");
    let a = world.reopen(&relay, 0).await;
    relay.connect(&a);
    wait_until("the restored relay is told", || !relay.refuses(&b)).await;
    assert!(relay.serves(&b).await);
    for core in [a, b] {
        close(core).await;
    }
    relay.stop().await;
}
